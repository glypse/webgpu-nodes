//! Expressions, attributes, `match`, `render` and `wgsl(…)`. Binary operators
//! are a Pratt loop; WGSL's rule that bitwise and logical operators don't mix
//! without parentheses is checked when a binary node is built.

use super::{Parser, R, describe, refused_keyword, syntax, unsupported};
use crate::ast::*;
use crate::error::{Code, Error};
use crate::lexer::Tok;

struct Operator {
    op: BinOp,
    bp: u8,
    pos: Pos,
    refusal: Option<&'static str>,
}

/// Nesting levels of expressions and unary operators the parser recurses through. Each level is
/// several stack frames, so a longer chain is refused as an error rather than overflowing the
/// stack. The printer keeps its own output well inside this (see `MAX_GROUP_INLINE_DEPTH`).
const MAX_EXPR_DEPTH: usize = 256;

impl Parser<'_> {
    /// Runs `parse` one nesting level deeper, or refuses when the text nests too deep.
    fn nested<T>(&mut self, parse: fn(&mut Self) -> R<T>) -> R<T> {
        if self.depth >= MAX_EXPR_DEPTH {
            return Err(syntax(
                self.cur().pos,
                "this expression is nested too deeply",
            ));
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    pub(super) fn expr(&mut self) -> R<Expr> {
        self.nested(Self::expr_inner)
    }

    fn expr_inner(&mut self) -> R<Expr> {
        let cond = self.binary(0)?;
        if !self.is_op("?") {
            return Ok(cond);
        }
        let q = self.next();
        self.report(unsupported(
            q.pos,
            "\"?:\" isn't supported; use `select(b, a, cond)`",
        ));
        let a = self.expr()?;
        self.expect_op(":", "write `select(b, a, cond)`")?;
        let b = self.expr()?;
        let pos = cond.pos;
        let args = [b, a, cond]
            .into_iter()
            .map(|value| Arg { name: None, value })
            .collect();
        Ok(Expr {
            pos,
            kind: ExprKind::Call {
                callee: Ident {
                    pos,
                    text: "select".to_string(),
                },
                type_args: Vec::new(),
                args,
            },
        })
    }

    fn binary(&mut self, min_bp: u8) -> R<Expr> {
        let mut lhs = self.unary()?;
        while let Some(operator) = self.peek_operator() {
            if operator.bp <= min_bp {
                break;
            }
            self.next();
            if let Some(message) = operator.refusal {
                self.report(unsupported(operator.pos, message));
            }
            self.skip_newlines();
            let rhs = self.binary(operator.bp)?;
            self.check_mix(operator.op, &lhs, operator.pos);
            self.check_mix(operator.op, &rhs, operator.pos);
            lhs = Expr {
                pos: lhs.pos,
                kind: ExprKind::Binary {
                    op: operator.op,
                    lhs: Box::new(lhs),
                    rhs: Box::new(rhs),
                },
            };
        }
        Ok(lhs)
    }

    fn peek_operator(&mut self) -> Option<Operator> {
        let t = self.cur().clone();
        let (op, bp, refusal) = match &t.tok {
            Tok::Op(o) => match *o {
                "||" => (BinOp::OrOr, 1, None),
                "&&" => (BinOp::AndAnd, 2, None),
                "==" => (BinOp::Eq, 3, None),
                "!=" => (BinOp::Ne, 3, None),
                "<" => (BinOp::Lt, 3, None),
                "<=" => (BinOp::Le, 3, None),
                ">" => (BinOp::Gt, 3, None),
                ">=" => (BinOp::Ge, 3, None),
                "|" => (BinOp::BitOr, 4, None),
                "^" => (BinOp::BitXor, 4, None),
                "&" => (BinOp::BitAnd, 4, None),
                "<<" => (BinOp::Shl, 5, None),
                ">>" => (BinOp::Shr, 5, None),
                "+" => (BinOp::Add, 6, None),
                "-" => (BinOp::Sub, 6, None),
                "*" => (BinOp::Mul, 7, None),
                "/" => (BinOp::Div, 7, None),
                "%" => (BinOp::Rem, 7, None),
                "**" => (
                    BinOp::Mul,
                    7,
                    Some("\"**\" isn't supported; use `pow(a, b)`"),
                ),
                _ => return None,
            },
            Tok::Ident(s) if s.as_str() == "and" => {
                (BinOp::AndAnd, 2, Some("\"and\" isn't supported; use `&&`"))
            }
            Tok::Ident(s) if s.as_str() == "or" => {
                (BinOp::OrOr, 1, Some("\"or\" isn't supported; use `||`"))
            }
            _ => return None,
        };
        Some(Operator {
            op,
            bp,
            pos: t.pos,
            refusal,
        })
    }

    fn check_mix(&mut self, op: BinOp, child: &Expr, pos: Pos) {
        let ExprKind::Binary { op: inner, .. } = &child.kind else {
            return;
        };
        if let Some((code, message)) = mix_error(op, *inner) {
            self.report(Error::new(pos, code, message));
        }
    }

    fn unary(&mut self) -> R<Expr> {
        self.nested(Self::unary_inner)
    }

    fn unary_inner(&mut self) -> R<Expr> {
        let t = self.cur().clone();
        let op = match &t.tok {
            Tok::Op("-") => Some(UnOp::Neg),
            Tok::Op("!") => Some(UnOp::Not),
            Tok::Op("~") => Some(UnOp::BitNot),
            Tok::Ident(s) if s.as_str() == "not" => {
                self.next();
                self.report(unsupported(t.pos, "\"not\" isn't supported; use `!`"));
                let operand = self.unary()?;
                return Ok(Expr {
                    pos: t.pos,
                    kind: ExprKind::Unary {
                        op: UnOp::Not,
                        operand: Box::new(operand),
                    },
                });
            }
            _ => None,
        };
        let Some(op) = op else {
            return self.postfix();
        };
        self.next();
        let operand = self.unary()?;
        Ok(Expr {
            pos: t.pos,
            kind: ExprKind::Unary {
                op,
                operand: Box::new(operand),
            },
        })
    }

    fn postfix(&mut self) -> R<Expr> {
        let mut expr = self.primary()?;
        while self.is_op(".") {
            self.next();
            let member = self.ident("a socket or swizzle name after \".\"")?;
            expr = Expr {
                pos: expr.pos,
                kind: ExprKind::Member {
                    base: Box::new(expr),
                    member,
                },
            };
        }
        Ok(expr)
    }

    fn primary(&mut self) -> R<Expr> {
        let t = self.cur().clone();
        match t.tok {
            Tok::Number(s) => {
                self.next();
                Ok(Expr {
                    pos: t.pos,
                    kind: ExprKind::Number(s),
                })
            }
            Tok::Str(s) => {
                self.next();
                Ok(Expr {
                    pos: t.pos,
                    kind: ExprKind::Str(s),
                })
            }
            Tok::RawStr(_) => Err(syntax(
                t.pos,
                "triple-quoted text is only for wgsl(…) code; write a \"…\" string here",
            )),
            Tok::Op("(") => {
                self.next();
                self.nl_ignore_push();
                let inner = self.expr()?;
                self.expect_op(")", "close the parenthesis with \")\"")?;
                self.nl_ignore_pop();
                Ok(Expr {
                    pos: t.pos,
                    kind: ExprKind::Paren(Box::new(inner)),
                })
            }
            Tok::Op("[") => self.index_switch(t.pos),
            Tok::Op("{") => {
                self.report(zone_as_value(t.pos));
                self.block()?;
                Ok(placeholder(t.pos))
            }
            Tok::Ident(name) => self.name_or_keyword(t.pos, name),
            other => Err(syntax(
                t.pos,
                format!(
                    "expected an expression, found {}; write a value such as `x`, `0.5` or `f(x)`",
                    describe(&other)
                ),
            )),
        }
    }

    fn name_or_keyword(&mut self, pos: Pos, name: String) -> R<Expr> {
        if let Some(message) = refused_keyword(&name) {
            return Err(unsupported(pos, message));
        }
        // A keyword right before `as` is a name: `passes passes as i { … }` counts by the input `passes`.
        let before_as = matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Ident(kw)) if kw == "as");
        // An attribute never follows a name, so one means a compute zone, whose `as` is optional.
        if name == "compute" && self.kernel_ahead() {
            self.next();
            let attrs = self.attrs()?;
            self.next();
            return self.wgsl(pos, Some(attrs));
        }
        let compute_ahead = name == "compute"
            && matches!(
                self.toks.get(self.pos + 1).map(|t| &t.tok),
                Some(Tok::Op("@"))
            );
        let zone_ahead = matches!(name.as_str(), "repeat" | "passes" | "simulate")
            && !before_as
            && self.zone_ahead();
        if zone_ahead || compute_ahead {
            self.report(zone_as_value(pos));
            self.statement_kind(&mut Vec::new())?;
            return Ok(placeholder(pos));
        }
        match name.as_str() {
            "true" | "false" => {
                self.next();
                return Ok(Expr {
                    pos,
                    kind: ExprKind::Bool(name == "true"),
                });
            }
            "match" => return self.match_expr(pos),
            "render" => return self.render_expr(pos),
            "_" => {
                return Err(syntax(
                    pos,
                    "\"_\" is only the wildcard of a match arm; write a name such as `x`",
                ));
            }
            _ => {}
        }
        self.next();
        self.name_tail(pos, name)
    }

    /// Whether a zone's `as <clock> {` follows on this line, which tells a zone
    /// from a variable called `repeat` (an enum variant, say).
    fn zone_ahead(&self) -> bool {
        let mut i = self.pos + 1;
        while let Some(token) = self.toks.get(i) {
            match &token.tok {
                Tok::Ident(kw) if kw == "as" => {
                    return matches!(self.toks.get(i + 1).map(|t| &t.tok), Some(Tok::Ident(_)))
                        && matches!(self.toks.get(i + 2).map(|t| &t.tok), Some(Tok::Op("{")));
                }
                Tok::Newline | Tok::Eof | Tok::Op("{" | "}") => return false,
                _ => i += 1,
            }
        }
        false
    }

    /// Whether `compute`, at hand, is a kernel's: `wgsl` comes after its attributes.
    fn kernel_ahead(&self) -> bool {
        let mut depth = 0;
        let mut after_at = false;
        for token in self.toks.iter().skip(self.pos + 1) {
            match &token.tok {
                Tok::Op("(") => depth += 1,
                Tok::Op(")") => depth -= 1,
                Tok::Op("@") if depth == 0 => {
                    after_at = true;
                    continue;
                }
                Tok::Ident(name) if depth == 0 && !after_at => return name == "wgsl",
                Tok::Ident(_) | Tok::Newline => {}
                Tok::Eof => return false,
                _ if depth == 0 => return false,
                _ => {}
            }
            after_at = false;
        }
        false
    }

    /// What follows a name: type arguments, a call, or nothing.
    fn name_tail(&mut self, pos: Pos, name: String) -> R<Expr> {
        let name_end = self.toks[self.pos - 1].end;
        let adjacent = self.toks[self.pos].start == name_end;
        let mut type_args = Vec::new();
        if adjacent && matches!(self.raw_ahead(0), Some(Tok::Op("<"))) && self.type_args_ahead() {
            type_args = self.type_args()?;
        }
        if !self.is_op("(") {
            if !type_args.is_empty() {
                return Err(syntax(
                    pos,
                    format!("type arguments go on a call: write `{name}<T>(…)`"),
                ));
            }
            return Ok(Expr {
                pos,
                kind: ExprKind::Name(name),
            });
        }
        if let Some(replacement) = constructor_replacement(&name) {
            self.report(unsupported(
                pos,
                format!("\"{name}(…)\" isn't supported; use `{replacement}(…)`"),
            ));
        }
        if name == "wgsl" {
            return self.wgsl(pos, None);
        }
        let callee = Ident { pos, text: name };
        self.next();
        self.nl_ignore_push();
        let args = self.call_args()?;
        self.nl_ignore_pop();
        Ok(Expr {
            pos,
            kind: ExprKind::Call {
                callee,
                type_args,
                args,
            },
        })
    }

    /// `(name = value) -> (name: type) """code"""`, after `wgsl`. `compute` holds the
    /// attributes of a kernel's.
    fn wgsl(&mut self, pos: Pos, compute: Option<Vec<Attr>>) -> R<Expr> {
        self.expect_op("(", "write the inputs as `wgsl(name = value)`")?;
        self.nl_ignore_push();
        let args = self.call_args()?;
        self.nl_ignore_pop();
        if !self.is_op("->") {
            return Err(syntax(
                pos,
                "wgsl(…) needs its outputs and code; write `-> (name: type) \"\"\"…\"\"\"`",
            ));
        }
        self.next();
        self.expect_op("(", "write the outputs as `-> (name: type)`")?;
        self.nl_ignore_push();
        let mut outputs = Vec::new();
        while !self.is_op(")") {
            let attrs = self.attrs()?;
            let name = self.binding("an output name")?;
            self.expect_op(":", "write each output as `name: type`")?;
            let ty = self.ty()?;
            outputs.push(Param { attrs, name, ty });
            if !self.eat_op(",") {
                break;
            }
        }
        self.expect_op(")", "close the outputs with \")\"")?;
        self.nl_ignore_pop();
        let module = if self.is_kw("module") {
            self.next();
            Some(self.wgsl_text("the wgsl module code")?)
        } else {
            None
        };
        let code = self.wgsl_text("the wgsl code")?;
        Ok(Expr {
            pos,
            kind: ExprKind::Wgsl {
                compute,
                args,
                outputs,
                module,
                code,
            },
        })
    }

    /// A `"""…"""` string holding WGSL, `what` naming it in the error.
    fn wgsl_text(&mut self, what: &str) -> R<String> {
        let t = self.cur().clone();
        let Tok::RawStr(text) = t.tok.clone() else {
            return Err(syntax(
                t.pos,
                format!(
                    "expected {what} in triple quotes, found {}; write `\"\"\"…\"\"\"`",
                    describe(&t.tok)
                ),
            ));
        };
        self.next();
        Ok(text)
    }

    /// Arguments after the opening parenthesis, through the closing one.
    fn call_args(&mut self) -> R<Vec<Arg>> {
        let mut args = Vec::new();
        loop {
            if self.is_op(")") {
                self.next();
                break;
            }
            let named = matches!(self.tok(), Tok::Ident(_))
                && matches!(self.raw_ahead(1), Some(Tok::Op("=")));
            let name = if named {
                let name = self.ident("an argument name")?;
                self.expect_op("=", "write a named argument as `name = value`")?;
                Some(name)
            } else {
                None
            };
            let value = self.expr()?;
            args.push(Arg { name, value });
            if self.eat_op(",") {
                continue;
            }
            self.expect_op(")", "close the call with \")\"")?;
            break;
        }
        Ok(args)
    }

    fn type_args_ahead(&self) -> bool {
        let mut depth: i32 = 0;
        let mut i = self.pos;
        loop {
            match self.toks.get(i).map(|t| &t.tok) {
                Some(Tok::Op("<")) => depth += 1,
                Some(Tok::Op(">")) => depth -= 1,
                Some(Tok::Op(">>")) => depth -= 2,
                Some(Tok::Op(",")) | Some(Tok::Op("|")) | Some(Tok::Ident(_)) => {}
                _ => return false,
            }
            i += 1;
            if depth <= 0 {
                return depth == 0
                    && matches!(self.toks.get(i).map(|t| &t.tok), Some(Tok::Op("(")));
            }
        }
    }

    fn index_switch(&mut self, pos: Pos) -> R<Expr> {
        self.next();
        self.nl_ignore_push();
        let mut cases = Vec::new();
        loop {
            if self.is_op("]") {
                self.next();
                break;
            }
            cases.push(self.expr()?);
            if self.eat_op(",") {
                continue;
            }
            self.expect_op("]", "close the list with \"]\"")?;
            break;
        }
        self.nl_ignore_pop();
        if !self.is_op("[") {
            return Ok(Expr {
                pos,
                kind: ExprKind::List(cases),
            });
        }
        self.next();
        self.nl_ignore_push();
        let index = self.expr()?;
        self.expect_op("]", "close the index with \"]\"")?;
        self.nl_ignore_pop();
        Ok(Expr {
            pos,
            kind: ExprKind::IndexSwitch {
                cases,
                index: Box::new(index),
            },
        })
    }

    fn match_expr(&mut self, pos: Pos) -> R<Expr> {
        self.next();
        let scrutinee = self.expr()?;
        let ty = if self.is_kw("as") {
            self.next();
            Some(self.ty()?)
        } else {
            None
        };
        self.expect_op(
            "{",
            "write the arms in braces: `match value { pattern => value }`",
        )?;
        self.nl_ignore.push(false);
        let mut arms = Vec::new();
        loop {
            self.skip_newlines();
            while self.eat_op(",") {
                self.skip_newlines();
            }
            if self.is_op("}") {
                self.next();
                break;
            }
            let arm_pos = self.cur().pos;
            let mut patterns = Vec::new();
            loop {
                if self.is_kw("_") {
                    let t = self.next();
                    patterns.push(Pattern::Wildcard(t.pos));
                } else {
                    patterns.push(Pattern::Value(self.unary()?));
                }
                if !self.eat_op("|") {
                    break;
                }
            }
            self.expect_op("=>", "write each arm as `pattern => value`")?;
            self.skip_newlines();
            let value = self.expr()?;
            arms.push(Arm {
                pos: arm_pos,
                patterns,
                value,
            });
            let separated = self.eat_op(",") || matches!(self.tok(), Tok::Newline | Tok::Op("}"));
            if !separated {
                let t = self.cur().clone();
                return Err(syntax(
                    t.pos,
                    format!(
                        "expected \",\" or a new line after the arm, found {}; separate the arms",
                        describe(&t.tok)
                    ),
                ));
            }
        }
        self.nl_ignore_pop();
        Ok(Expr {
            pos,
            kind: ExprKind::Match {
                scrutinee: Box::new(scrutinee),
                ty,
                arms,
            },
        })
    }

    fn render_expr(&mut self, pos: Pos) -> R<Expr> {
        self.next();
        let attrs = self.attrs()?;
        let body = self.block()?;
        Ok(Expr {
            pos,
            kind: ExprKind::Render { attrs, body },
        })
    }

    /// Attributes before a statement, a group or a render: `@name` or `@name(args)`.
    pub(super) fn attrs(&mut self) -> R<Vec<Attr>> {
        let mut attrs = Vec::new();
        while self.is_op("@") {
            attrs.push(self.attr()?);
            // Attributes may sit on the lines above what they apply to.
            self.skip_newlines();
        }
        Ok(attrs)
    }

    /// One attribute, without looking past its line.
    pub(super) fn attr(&mut self) -> R<Attr> {
        let at = self.next();
        let name = self.ident("an attribute name after \"@\"")?;
        let args = if self.is_op("(") {
            self.next();
            self.nl_ignore_push();
            let args = self.attr_args()?;
            self.nl_ignore_pop();
            Some(args)
        } else {
            None
        };
        Ok(Attr {
            pos: at.pos,
            name,
            args,
        })
    }

    /// Attribute arguments after the opening parenthesis, through the closing one.
    fn attr_args(&mut self) -> R<Vec<AttrArg>> {
        let mut args = Vec::new();
        loop {
            if self.is_op(")") {
                self.next();
                break;
            }
            let is_name = matches!(self.tok(), Tok::Ident(_));
            let after = self.raw_ahead(1).cloned();
            let arg = if is_name && matches!(after, Some(Tok::Op(":"))) {
                let name = self.ident("a type variable")?;
                self.expect_op(":", "write `name: type`")?;
                AttrArg::TypeMatch {
                    name,
                    ty: self.ty()?,
                }
            } else if is_name && matches!(after, Some(Tok::Op("="))) {
                let name = self.ident("an argument name")?;
                self.expect_op("=", "write a named argument as `name = value`")?;
                AttrArg::Named {
                    name,
                    value: self.expr()?,
                }
            } else {
                AttrArg::Value(self.expr()?)
            };
            args.push(arg);
            if self.eat_op(",") {
                continue;
            }
            self.expect_op(")", "close the attribute with \")\"")?;
            break;
        }
        Ok(args)
    }
}

/// The WGSL constructor a GLSL-style call is written as instead.
fn constructor_replacement(name: &str) -> Option<&'static str> {
    Some(match name {
        "vec2" => "vec2f",
        "vec3" => "vec3f",
        "vec4" => "vec4f",
        "float" => "f32",
        "int" => "i32",
        "uint" => "u32",
        _ => return None,
    })
}

fn is_rel(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
    )
}

fn is_bitwise(op: BinOp) -> bool {
    matches!(
        op,
        BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor | BinOp::Shl | BinOp::Shr
    )
}

fn is_logical(op: BinOp) -> bool {
    matches!(op, BinOp::AndAnd | BinOp::OrOr)
}

fn symbol(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "+",
        BinOp::Sub => "-",
        BinOp::Mul => "*",
        BinOp::Div => "/",
        BinOp::Rem => "%",
        BinOp::Eq => "==",
        BinOp::Ne => "!=",
        BinOp::Lt => "<",
        BinOp::Le => "<=",
        BinOp::Gt => ">",
        BinOp::Ge => ">=",
        BinOp::AndAnd => "&&",
        BinOp::OrOr => "||",
        BinOp::BitAnd => "&",
        BinOp::BitOr => "|",
        BinOp::BitXor => "^",
        BinOp::Shl => "<<",
        BinOp::Shr => ">>",
    }
}

/// The error for a binary operator with an unparenthesised child it can't mix with.
fn mix_error(outer: BinOp, inner: BinOp) -> Option<(Code, String)> {
    if is_rel(outer) && is_rel(inner) {
        return Some((
            Code::Syntax,
            "comparisons can't be chained; wrap one in ( )".to_string(),
        ));
    }
    let bitwise_chain =
        outer == inner && matches!(outer, BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor);
    let bitwise_clash = (is_bitwise(outer) || is_bitwise(inner)) && !bitwise_chain;
    let logical_clash = is_logical(outer) && is_logical(inner) && outer != inner;
    if bitwise_clash || logical_clash {
        return Some((
            Code::OperatorMix,
            format!(
                "`{}` can't be mixed with `{}` without parentheses; wrap one side in ( )",
                symbol(outer),
                symbol(inner)
            ),
        ));
    }
    None
}

/// The error for a zone written where a value goes: a zone is a statement whose
/// state names hold its result, so the text rewrites it that way.
fn zone_as_value(pos: Pos) -> Error {
    syntax(
        pos,
        "a zone is a statement, not a value: its state names hold its result after the block; write `repeat … { state sum … }` and then `out color = sum / n`",
    )
}

/// What a zone in value position becomes after its error, so the rest of the statement parses.
fn placeholder(pos: Pos) -> Expr {
    Expr {
        pos,
        kind: ExprKind::Number("0".to_owned()),
    }
}
