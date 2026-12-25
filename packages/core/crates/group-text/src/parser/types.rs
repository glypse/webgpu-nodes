//! Types: names, `vec3<f32>`, unions, and `enum` with its variants.

use super::{Parser, R, describe, syntax, unsupported};
use crate::ast::*;
use crate::lexer::Tok;

impl Parser<'_> {
    pub(super) fn ty(&mut self) -> R<Type> {
        let first = self.single_type()?;
        if !self.is_op("|") {
            return Ok(first);
        }
        let pos = first.pos;
        let mut members = vec![first];
        while self.eat_op("|") {
            members.push(self.single_type()?);
        }
        Ok(Type {
            pos,
            kind: TypeKind::Union(members),
        })
    }

    fn single_type(&mut self) -> R<Type> {
        let t = self.cur().clone();
        let name = match &t.tok {
            Tok::Ident(s) => s.clone(),
            other => {
                return Err(syntax(
                    t.pos,
                    format!(
                        "expected a type, found {}; write a type such as `f32` or `vec3f`",
                        describe(other)
                    ),
                ));
            }
        };
        if name == "enum" {
            self.next();
            return self.enum_type(t.pos);
        }
        if name == "array" && matches!(self.raw_ahead(1), Some(Tok::Op("<"))) {
            self.next();
            return self.array_type(t.pos);
        }
        // `vec3<f32>` is WGSL's generic form; the bare `vec3` is refused.
        let generic = matches!(self.raw_ahead(1), Some(Tok::Op("<")));
        let refusal = match name.as_str() {
            "vec2" | "vec3" | "vec4" if !generic => Some(format!(
                "\"{name}\" isn't supported as a type; use `{name}f`"
            )),
            "float" => Some("\"float\" isn't supported as a type; use `f32`".to_string()),
            "int" => Some("\"int\" isn't supported as a type; use `i32`".to_string()),
            "uint" => Some("\"uint\" isn't supported as a type; use `u32`".to_string()),
            _ => None,
        };
        if let Some(message) = refusal {
            self.report(unsupported(t.pos, message));
        }
        self.next();
        if self.is_op("<") {
            let args = self.type_args()?;
            return Ok(Type {
                pos: t.pos,
                kind: TypeKind::Generic { name, args },
            });
        }
        Ok(Type {
            pos: t.pos,
            kind: TypeKind::Named(name),
        })
    }

    /// `<f32, 512>`, after `array`.
    fn array_type(&mut self, pos: Pos) -> R<Type> {
        self.expect_op("<", "write the array as `array<f32, 512>`")?;
        let element = self.single_type()?;
        self.expect_op(
            ",",
            "write the array's length after its element: `array<f32, 512>`",
        )?;
        let t = self.cur().clone();
        let Tok::Number(length) = t.tok else {
            return Err(syntax(
                t.pos,
                format!(
                    "expected the array's length, found {}; write a whole number such as `512`",
                    describe(&t.tok)
                ),
            ));
        };
        self.next();
        self.expect_op(">", "close the array's arguments with \">\"")?;
        Ok(Type {
            pos,
            kind: TypeKind::Array {
                element: Box::new(element),
                length,
            },
        })
    }

    /// `<T, U>`, with the closing angle bracket possibly the first half of a `>>` token.
    pub(super) fn type_args(&mut self) -> R<Vec<Type>> {
        self.expect_op("<", "write the type arguments as `<T>`")?;
        let mut args = Vec::new();
        loop {
            args.push(self.ty()?);
            if !self.eat_op(",") {
                break;
            }
        }
        let t = self.cur().clone();
        match t.tok {
            Tok::Op(">") => {
                self.next();
            }
            Tok::Op(">>") => {
                self.sync_token_mut().tok = Tok::Op(">");
            }
            other => {
                return Err(syntax(
                    t.pos,
                    format!(
                        "expected \">\", found {}; close the type arguments with \">\"",
                        describe(&other)
                    ),
                ));
            }
        }
        Ok(args)
    }

    fn sync_token_mut(&mut self) -> &mut crate::lexer::Token {
        self.cur();
        &mut self.toks[self.pos]
    }

    /// `enum`, after the keyword: an optional `(T)` for a type variable, then the variants.
    fn enum_type(&mut self, pos: Pos) -> R<Type> {
        let mut param = None;
        if self.eat_op("(") {
            param = Some(self.ident("a type variable")?);
            self.expect_op(")", "write the enum's type variable as `enum(T) { … }`")?;
        }
        self.expect_op("{", "write the variants in braces: `enum { a, b }`")?;
        self.nl_ignore_push();
        let mut variants = Vec::new();
        loop {
            if self.is_op("}") {
                self.next();
                break;
            }
            let attrs = self.attrs()?;
            let name = self.ident("a variant name")?;
            let shown_for = if self.eat_op("(") {
                let ty = self.ty()?;
                self.expect_op(")", "close the variant's types with \")\"")?;
                Some(ty)
            } else {
                None
            };
            let value = if self.eat_op("=") {
                Some(self.expr()?)
            } else {
                None
            };
            let label = self.opt_str();
            variants.push(Variant {
                attrs,
                name,
                value,
                shown_for,
                label,
            });
            if self.eat_op(",") {
                continue;
            }
            self.expect_op("}", "close the variants with \"}\"")?;
            break;
        }
        self.nl_ignore_pop();
        Ok(Type {
            pos,
            kind: TypeKind::Enum { param, variants },
        })
    }
}
