//! Simplifies a function body's `let`s. A `let` whose whole value is an
//! identifier bound by another `let` or a parameter is dropped, and its reads
//! use that identifier instead. A `let` nothing reads is dropped when its value
//! has no effect, along with whatever only it read. A `select` whose condition is the literal
//! `true` or `false` is its chosen operand.
//!
//! The work is on tokens, never substrings: a name changes only where it is a
//! whole identifier outside a member access (`x.y`). A name declared more than
//! once in a body (shadowing, a reused name), or declared by anything but a
//! `let` or a parameter, is never renamed or dropped.

use std::collections::BTreeMap;
use std::ops::Range;

use rustc_hash::FxHashMap;

#[cfg(test)]
mod tests;

/// Delimits the placeholders of group names (`generate.rs`'s `group_placeholder`).
const GROUP_MARK: char = '\u{1}';

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Class {
    /// A name, a keyword, or a group's placeholder name.
    Ident,
    /// `=` and the compound assignments.
    Assign,
    Op,
}

#[derive(Clone, Copy, Debug)]
struct Token {
    class: Class,
    start: usize,
    end: usize,
}

const MULTI_CHAR_OPS: &[&str] = &[
    "<<=", ">>=", "==", "!=", "<=", ">=", "&&", "||", "<<", ">>", "++", "--", "->", "+=", "-=",
    "*=", "/=", "%=", "&=", "|=", "^=",
];

/// Tokens of WGSL text. Comments are skipped.
fn tokenize(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 4);
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c.is_ascii_whitespace() {
            i += 1;
        } else if c == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = text[i..].find('\n').map_or(bytes.len(), |n| i + n);
        } else if c == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = text[i + 2..]
                .find("*/")
                .map_or(bytes.len(), |n| i + 2 + n + 2);
        } else if c == GROUP_MARK as u8 && bytes[i + 1..].contains(&(GROUP_MARK as u8)) {
            // A group's placeholder name, read as one identifier.
            let start = i;
            let close = bytes[i + 1..]
                .iter()
                .position(|&b| b == GROUP_MARK as u8)
                .unwrap_or(0);
            i += close + 2;
            out.push(Token {
                class: Class::Ident,
                start,
                end: i,
            });
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            out.push(Token {
                class: Class::Ident,
                start,
                end: i,
            });
        } else if c.is_ascii_digit() {
            // Numbers are never names, members or statement parts: they are not tokens.
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'.')
            {
                i += 1;
            }
        } else if b"<>=!&|+-*/%^".contains(&c)
            && let Some(op) = MULTI_CHAR_OPS.iter().find(|op| text[i..].starts_with(*op))
        {
            out.push(operator(i, i + op.len(), text));
            i += op.len();
        } else {
            let len = text[i..].chars().next().map_or(1, char::len_utf8);
            out.push(operator(i, i + len, text));
            i += len;
        }
    }
    out
}

fn operator(start: usize, end: usize, text: &str) -> Token {
    let op = &text[start..end];
    let assign = op.ends_with('=') && !matches!(op, "==" | "!=" | "<=" | ">=");
    Token {
        class: if assign { Class::Assign } else { Class::Op },
        start,
        end,
    }
}

/// Which statement declares a name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Binding {
    Let,
    Var,
    Param,
    /// Anything else declaring a name (`const`, or a `let` we can't read).
    Other,
}

#[derive(Clone, Debug)]
struct Statement {
    /// Token index of `let`.
    start: usize,
    /// Token index of the closing `;`.
    end: usize,
    /// Token indices of the value.
    value: Range<usize>,
}

#[derive(Clone, Debug)]
struct Decl {
    /// The name's symbol.
    sym: u32,
    binding: Binding,
    /// Where the name is declared: 0 for a parameter, else its token index + 1.
    order: usize,
    statement: Option<Statement>,
    removed: bool,
}

/// Every name of a body, by a number: a name is hashed once, then indexed.
#[derive(Default)]
struct Symbols<'x> {
    names: Vec<&'x str>,
    index: FxHashMap<&'x str, u32>,
}

impl<'x> Symbols<'x> {
    fn intern(&mut self, name: &'x str) -> u32 {
        if let Some(&sym) = self.index.get(name) {
            return sym;
        }
        let sym = u32::try_from(self.names.len()).unwrap_or(u32::MAX);
        self.names.push(name);
        self.index.insert(name, sym);
        sym
    }
}

/// The tokens of one pass over a body, and the name each now has.
struct Body<'t> {
    text: &'t str,
    tokens: Vec<Token>,
    /// The symbol of each identifier token (`u32::MAX` for the others); a rename changes it.
    current: Vec<u32>,
    /// The symbol each identifier token had in the text.
    original: Vec<u32>,
    /// Whether each token names a declaration, not a read.
    declared_at: Vec<bool>,
    /// Whether each token is in a removed statement.
    removed: Vec<bool>,
    symbols: Symbols<'t>,
}

impl<'t> Body<'t> {
    fn word(&self, k: usize) -> &'t str {
        &self.text[self.tokens[k].start..self.tokens[k].end]
    }

    fn name(&self, k: usize) -> &'t str {
        self.symbols.names[self.current[k] as usize]
    }

    fn is_op(&self, k: usize, op: &str) -> bool {
        self.tokens[k].class == Class::Op && self.word(k) == op
    }

    fn is_member(&self, k: usize) -> bool {
        k > 0 && self.is_op(k - 1, ".")
    }

    /// Whether token `k` is a read of a name: an identifier, not a declaration, a member or removed.
    fn is_read(&self, k: usize) -> bool {
        self.tokens[k].class == Class::Ident
            && !self.removed[k]
            && !self.declared_at[k]
            && !self.is_member(k)
    }

    /// The `let` at token `k` as a statement: its `=` and closing `;` at depth 0.
    fn statement_at(&self, k: usize) -> Option<Statement> {
        let mut depth = 0usize;
        let mut eq = None;
        for j in k + 2..self.tokens.len() {
            let t = self.tokens[j];
            if t.class == Class::Op {
                match self.word(j) {
                    "(" | "[" | "{" => depth += 1,
                    ")" | "]" | "}" => {
                        if depth == 0 {
                            return None;
                        }
                        depth -= 1;
                    }
                    ";" if depth == 0 => {
                        return Some(Statement {
                            start: k,
                            end: j,
                            value: eq? + 1..j,
                        });
                    }
                    _ => {}
                }
            } else if t.class == Class::Assign && depth == 0 && eq.is_none() && self.word(j) == "="
            {
                eq = Some(j);
            }
        }
        None
    }
}

/// Whether a call to `name` has no effect that a dropped `let` would lose.
fn pure_call(name: &str, is_pure_group: &dyn Fn(&str) -> bool) -> bool {
    if is_pure_group(name) {
        return true;
    }
    if name.starts_with("atomic") || name.contains("Barrier") {
        return false;
    }
    if matches!(name, "textureStore" | "workgroupUniformLoad") {
        return false;
    }
    if name.starts_with("safeDiv") || name.starts_with("safeMod") || name.starts_with("safePow") {
        return true;
    }
    PURE_TYPE_PREFIXES.iter().any(|p| name.starts_with(p)) || PURE_BUILTINS.contains(&name)
}

const PURE_TYPE_PREFIXES: &[&str] = &["vec", "mat", "array", "f32", "f16", "i32", "u32", "bool"];

const PURE_BUILTINS: &[&str] = &[
    "abs",
    "acos",
    "asin",
    "atan",
    "atan2",
    "ceil",
    "clamp",
    "cos",
    "cosh",
    "cross",
    "degrees",
    "determinant",
    "distance",
    "dot",
    "exp",
    "exp2",
    "faceForward",
    "floor",
    "fma",
    "fract",
    "fwidth",
    "dpdx",
    "dpdy",
    "inverseSqrt",
    "length",
    "log",
    "log2",
    "max",
    "min",
    "mix",
    "modf",
    "normalize",
    "pow",
    "radians",
    "reflect",
    "refract",
    "round",
    "select",
    "sign",
    "sin",
    "sinh",
    "smoothstep",
    "sqrt",
    "step",
    "tan",
    "tanh",
    "transpose",
    "trunc",
    "textureSample",
    "textureSampleLevel",
    "textureSampleBias",
    "textureSampleGrad",
    "textureLoad",
    "textureDimensions",
    "textureNumLevels",
    "textureNumLayers",
    "textureNumSamples",
    "arrayLength",
    "countOneBits",
    "countLeadingZeros",
    "countTrailingZeros",
    "extractBits",
    "insertBits",
    "firstLeadingBit",
    "firstTrailingBit",
    "reverseBits",
    "bitcast",
    "pack4x8unorm",
    "unpack4x8unorm",
    "pack2x16float",
    "unpack2x16float",
    "saturate",
    "frexp",
    "ldexp",
    "quantizeToF16",
];

/// `text` with each `select(x, y, true)` written as `y`, and `select(x, y, false)` as `x`: the
/// same value bit for bit, as `select` only picks one of its two operands. `None` when there
/// is none to fold. A `select` stays when its other operand has an effect, or when the chosen
/// one may owe its type to the other (`1`, `vec2(1, 2)`).
fn fold_constant_selects(text: &str, is_pure_group: &dyn Fn(&str) -> bool) -> Option<String> {
    if !text.contains("select(") || !(text.contains(", true)") || text.contains(", false)")) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    let mut changed = false;
    while let Some(found) = text[at..].find("select(") {
        let start = at + found;
        let open = start + "select".len();
        let named =
            start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let Some((args, close)) = (!named).then(|| select_operands(text, open)).flatten() else {
            out.push_str(&text[at..open]);
            at = open;
            continue;
        };
        let keep = match args[2].trim() {
            "true" => 1,
            "false" => 0,
            _ => {
                out.push_str(&text[at..open]);
                at = open;
                continue;
            }
        };
        let pure = identifiers(args[1 - keep])
            .all(|(name, called)| !called || pure_call(name, is_pure_group));
        if !pure || !has_own_type(args[keep]) {
            out.push_str(&text[at..open]);
            at = open;
            continue;
        }
        let kept = fold_constant_selects(args[keep], is_pure_group)
            .unwrap_or_else(|| args[keep].to_owned());
        let kept = kept.trim();
        let simple = kept
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.');
        let whole = text[..start].ends_with("= ") && text[close + 1..].starts_with(';');
        out.push_str(&text[at..start]);
        if simple || whole {
            out.push_str(kept);
        } else {
            out.push('(');
            out.push_str(kept);
            out.push(')');
        }
        at = close + 1;
        changed = true;
    }
    out.push_str(&text[at..]);
    changed.then_some(out)
}

/// The identifiers of `text`, each with whether it's called.
fn identifiers(text: &str) -> impl Iterator<Item = (&str, bool)> {
    tokenize(text)
        .into_iter()
        .filter(|token| token.class == Class::Ident)
        .map(move |token| {
            let called = text[token.end..].trim_start().starts_with('(');
            (&text[token.start..token.end], called)
        })
}

/// Whether an expression names a value or a type, so its type doesn't come from what it's used
/// with, as that of `1`, `min(1, 2)` or `vec2(1, 2)` does.
fn has_own_type(text: &str) -> bool {
    identifiers(text).any(|(name, called)| {
        !called
            || !(PURE_BUILTINS.contains(&name)
                || matches!(name, "vec2" | "vec3" | "vec4" | "array")
                || name.starts_with("mat"))
    })
}

/// The three operands of the call whose `(` is at `open`, and where its `)` is.
fn select_operands(text: &str, open: usize) -> Option<([&str; 3], usize)> {
    let bytes = text.as_bytes();
    let mut depth = 0usize;
    let mut cuts = Vec::new();
    for (i, &b) in bytes.iter().enumerate().skip(open) {
        match b {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return (cuts.len() == 2).then(|| {
                        (
                            [
                                &text[open + 1..cuts[0]],
                                &text[cuts[0] + 1..cuts[1]],
                                &text[cuts[1] + 1..i],
                            ],
                            i,
                        )
                    });
                }
            }
            b',' if depth == 1 => cuts.push(i),
            _ => {}
        }
    }
    None
}

/// The group placeholder names a text holds, in order.
pub(super) fn placeholders(text: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(GROUP_MARK) {
        let after = &rest[start + GROUP_MARK.len_utf8()..];
        let Some(end) = after.find(GROUP_MARK) else {
            break;
        };
        let stop = start + 2 * GROUP_MARK.len_utf8() + end;
        names.push(&rest[start..stop]);
        rest = &rest[stop..];
    }
    names
}

/// Whether a group function's text writes anything: an assignment, an increment,
/// a pointer or an atomic, a barrier, or a texture store, or a call to a group
/// function `writes_group` says writes (its placeholder is the name in `text`).
pub(super) fn writes(text: &str, writes_group: &dyn Fn(&str) -> bool) -> bool {
    let mut rest = text;
    while let Some(start) = rest.find(GROUP_MARK) {
        let after = &rest[start + GROUP_MARK.len_utf8()..];
        let Some(end) = after.find(GROUP_MARK) else {
            break;
        };
        let name = &rest[start..start + 2 * GROUP_MARK.len_utf8() + end];
        if writes_group(name) {
            return true;
        }
        rest = &after[end + GROUP_MARK.len_utf8()..];
    }
    if [
        "atomic",
        "Barrier",
        "ptr",
        "textureStore",
        "workgroupUniformLoad",
        "++",
        "--",
    ]
    .iter()
    .any(|word| text.contains(word))
    {
        return true;
    }
    // An `=` that isn't a comparison, outside a declaration's statement, writes.
    let bytes = text.as_bytes();
    let mut statement_start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b';' | b'{' | b'}' => statement_start = i + 1,
            b'=' => {
                let before = i.checked_sub(1).map(|p| bytes[p]);
                let after = bytes.get(i + 1).copied();
                let comparison = match (before, after) {
                    (_, Some(b'=')) | (Some(b'=' | b'!'), _) => true,
                    // `<=` and `>=`, but `<<=` and `>>=` assign.
                    (Some(b'<' | b'>'), _) => i < 2 || bytes[i - 2] != bytes[i - 1],
                    _ => false,
                };
                if comparison {
                    continue;
                }
                let segment = &text[statement_start..i];
                if !["let ", "var ", "const "]
                    .iter()
                    .any(|kw| segment.contains(kw))
                {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// Simplifies a body's statements, `lines`, and the `tails` that read them (the
/// return value's expressions). `params` are the function's parameters, and
/// `is_pure_group` tells which group functions have no effect.
///
/// `line_map` follows the statements: a node's range is kept over the statements
/// that remain, so an empty range is a node whose statements were all dropped.
pub(super) fn simplify_body(
    lines: &mut Vec<String>,
    line_map: &mut BTreeMap<String, Range<usize>>,
    tails: &mut [String],
    params: &[&str],
    is_pure_group: &dyn Fn(&str) -> bool,
) {
    for text in lines.iter_mut().chain(tails.iter_mut()) {
        if let Some(folded) = fold_constant_selects(text, is_pure_group) {
            *text = folded;
        }
    }
    let body_len = lines.len();
    let items: Vec<&str> = lines
        .iter()
        .chain(tails.iter())
        .map(String::as_str)
        .collect();
    let mut text = String::with_capacity(items.iter().map(|i| i.len() + 1).sum());
    let mut starts = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            text.push('\n');
        }
        starts.push(text.len());
        text.push_str(item);
    }
    let lens: Vec<usize> = items.iter().map(|i| i.len()).collect();
    drop(items);

    let tokens = tokenize(&text);
    let mut symbols = Symbols::default();
    symbols.index.reserve(tokens.len() / 8);
    let mut body = Body {
        text: &text,
        current: vec![u32::MAX; tokens.len()],
        original: vec![u32::MAX; tokens.len()],
        declared_at: vec![false; tokens.len()],
        removed: vec![false; tokens.len()],
        tokens,
        symbols,
    };
    for k in 0..body.tokens.len() {
        if body.tokens[k].class == Class::Ident {
            let sym = body.symbols.intern(body.word(k));
            body.current[k] = sym;
            body.original[k] = sym;
        }
    }
    let param_syms: Vec<u32> = params.iter().map(|&p| body.symbols.intern(p)).collect();

    let mut decls: Vec<Decl> = param_syms
        .iter()
        .map(|&sym| Decl {
            sym,
            binding: Binding::Param,
            order: 0,
            statement: None,
            removed: false,
        })
        .collect();
    let item_of = |offset: usize| starts.partition_point(|&s| s <= offset) - 1;
    for k in 0..body.tokens.len() {
        if body.tokens[k].class != Class::Ident || body.is_member(k) {
            continue;
        }
        let binding = match body.word(k) {
            "let" => Binding::Let,
            "var" => Binding::Var,
            "const" => Binding::Other,
            _ => continue,
        };
        let Some(name_token) = body.tokens.get(k + 1).copied() else {
            continue;
        };
        if name_token.class != Class::Ident {
            continue;
        }
        body.declared_at[k + 1] = true;
        // A statement counts only in the body; a declaration in the return value is never touched.
        let in_body = item_of(body.tokens[k].start) < body_len;
        let statement = (binding == Binding::Let && in_body)
            .then(|| body.statement_at(k))
            .flatten();
        decls.push(Decl {
            sym: body.current[k + 1],
            binding: if binding == Binding::Let && statement.is_none() {
                Binding::Other
            } else {
                binding
            },
            order: k + 1,
            statement,
            removed: false,
        });
    }

    // How many declarations each symbol has, and the declaration of each symbol declared once.
    let mut declared = vec![0usize; body.symbols.names.len()];
    for decl in &decls {
        declared[decl.sym as usize] += 1;
    }
    let mut decl_of = vec![usize::MAX; body.symbols.names.len()];
    for (i, decl) in decls.iter().enumerate() {
        if declared[decl.sym as usize] == 1 {
            decl_of[decl.sym as usize] = i;
        }
    }
    let unique = |decl: &Decl| declared[decl.sym as usize] == 1;

    // Aliases: `let a = b;` with `b` a let or parameter declared before it. Every read of `a`
    // becomes `b`. A read of `a` before its declaration would name something else, so it stays.
    // The read tokens of each symbol, in the text's order, in one list: `read_of[sym]` is its range.
    let mut read_of = vec![0usize; body.symbols.names.len() + 1];
    for k in 0..body.tokens.len() {
        if body.is_read(k) {
            read_of[body.current[k] as usize + 1] += 1;
        }
    }
    for sym in 0..body.symbols.names.len() {
        read_of[sym + 1] += read_of[sym];
    }
    let mut fill = read_of.clone();
    let mut reads = vec![0usize; read_of[body.symbols.names.len()]];
    for k in 0..body.tokens.len() {
        if body.is_read(k) {
            let slot = &mut fill[body.current[k] as usize];
            reads[*slot] = k;
            *slot += 1;
        }
    }
    for di in 0..decls.len() {
        let decl = &decls[di];
        if decl.binding != Binding::Let || !unique(decl) || decl.removed {
            continue;
        }
        let Some(statement) = decl.statement.clone() else {
            continue;
        };
        if statement.value.len() != 1 {
            continue;
        }
        let source_token = statement.value.start;
        if body.tokens[source_token].class != Class::Ident || body.is_member(source_token) {
            continue;
        }
        let source = body.current[source_token];
        let si = decl_of[source as usize];
        if si == usize::MAX {
            continue;
        }
        let source_decl = &decls[si];
        if !matches!(source_decl.binding, Binding::Let | Binding::Param)
            || source_decl.order >= decl.order
        {
            continue;
        }
        // A name's reads are only renamed when its own alias is decided: a later alias renames
        // into an earlier name, never the reverse, so these are still the original reads.
        let uses = &reads[read_of[decl.sym as usize]..read_of[decl.sym as usize + 1]];
        if uses.iter().any(|&k| k < statement.start) {
            continue;
        }
        for &k in uses {
            body.current[k] = source;
        }
        body.removed[statement.start..=statement.end].fill(true);
        decls[di].removed = true;
    }

    // Dead lets: a `let` nothing reads, with a value that has no effect, goes; what only
    // it read goes with it. Reverse order drops a reader before what it reads.
    let mut count = vec![0usize; body.symbols.names.len()];
    for k in 0..body.tokens.len() {
        if body.is_read(k) {
            count[body.current[k] as usize] += 1;
        }
    }
    for di in (0..decls.len()).rev() {
        let decl = &decls[di];
        if decl.binding != Binding::Let || !unique(decl) || decl.removed {
            continue;
        }
        let Some(statement) = decl.statement.clone() else {
            continue;
        };
        if count[decl.sym as usize] > 0 {
            continue;
        }
        let pure = statement.value.clone().all(|k| {
            let t = body.tokens[k];
            match t.class {
                Class::Assign => false,
                Class::Ident
                    if !body.is_member(k)
                        && k + 1 < body.tokens.len()
                        && body.is_op(k + 1, "(") =>
                {
                    pure_call(body.name(k), is_pure_group)
                }
                _ => true,
            }
        });
        if !pure {
            continue;
        }
        // The value's reads go before the statement is marked removed, as `is_read` ignores removed tokens.
        for k in statement.value.clone() {
            if body.is_read(k) {
                let c = &mut count[body.current[k] as usize];
                *c = c.saturating_sub(1);
            }
        }
        body.removed[statement.start..=statement.end].fill(true);
        decls[di].removed = true;
    }

    // The edits: removed statements, and the renamed reads outside them.
    let mut edits: Vec<(usize, usize, &str)> = Vec::new();
    for decl in decls.iter().filter(|d| d.removed) {
        if let Some(statement) = &decl.statement {
            let first = body.tokens[statement.start];
            let last = body.tokens[statement.end];
            edits.push((first.start, last.end, ""));
        }
    }
    for k in 0..body.tokens.len() {
        let t = body.tokens[k];
        if t.class == Class::Ident && !body.removed[k] && body.current[k] != body.original[k] {
            edits.push((t.start, t.end, body.name(k)));
        }
    }
    if edits.is_empty() {
        return;
    }
    edits.sort_by_key(|e| e.0);

    // Apply the edits item by item, moving the untouched items' text. An edit inside a
    // removed statement is dropped with it.
    let items: Vec<String> = lines
        .drain(..)
        .chain(tails.iter_mut().map(std::mem::take))
        .collect();
    let mut kept: Vec<Option<String>> = Vec::with_capacity(items.len());
    for (i, item) in items.into_iter().enumerate() {
        let (from, to) = (starts[i], starts[i] + lens[i]);
        let first = edits.partition_point(|e| e.0 < from);
        let last = edits.partition_point(|e| e.0 < to);
        if first == last {
            kept.push(Some(item));
            continue;
        }
        let mut out = String::with_capacity(item.len());
        let mut at = from;
        for &(start, end, replacement) in &edits[first..last] {
            if start < at {
                continue;
            }
            out.push_str(&text[at..start]);
            out.push_str(replacement);
            at = end;
        }
        out.push_str(&text[at..to]);
        let dropped = i < body_len && out.trim().is_empty();
        kept.push((!dropped).then_some(out));
    }

    let mut kept_before = vec![0usize; kept.len() + 1];
    for (i, item) in kept.iter().enumerate() {
        kept_before[i + 1] = kept_before[i] + usize::from(item.is_some());
    }
    for range in line_map.values_mut() {
        let start = kept_before[range.start.min(body_len)];
        let end = kept_before[range.end.min(body_len)];
        *range = start..end;
    }
    let mut survivors = kept.into_iter().flatten();
    *lines = survivors.by_ref().take(kept_before[body_len]).collect();
    for tail in tails.iter_mut() {
        if let Some(text) = survivors.next() {
            *tail = text;
        }
    }
}
