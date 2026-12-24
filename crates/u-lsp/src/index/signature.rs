//! Distinguish a partially typed signature from a call. A missing ')' or
//! return type can leave the whole declaration out of the recovered AST.
use super::{Index, TokenKind};

impl Index {
    /// Check for an ordinary or generator function, including a generic
    /// declaration and an unnamed callable implementation.
    pub fn declaration_parameters(&self, open: usize) -> bool {
        let mut head = open;
        if head > 0 && self.token(head - 1) == ">" {
            head -= 1;
            while head > 0
                && matches!(
                    self.tokens[head - 1].kind,
                    TokenKind::Ident | TokenKind::Comment | TokenKind::Punct(',')
                )
            {
                head -= 1;
            }
            if head == 0 || self.token(head - 1) != "<" {
                return false;
            }
            head -= 1;
        }
        if head > 0 && self.tokens[head - 1].kind == TokenKind::Ident {
            head -= 1;
        }
        if head > 0 && self.token(head - 1) == "*" {
            head -= 1;
        }
        head > 0 && self.token(head - 1) == "fn" && (head < 2 || self.token(head - 2) != ".")
    }

    /// A colon inside a default expression can name a call argument. Look
    /// for the innermost open parenthesis, skipping earlier defaults.
    fn annotation_colon(&self, colon: usize) -> bool {
        if colon < 2
            || self.tokens[colon - 1].kind != TokenKind::Ident
            || self.named_args.contains_key(&(colon - 1))
        {
            return false;
        }
        if matches!(self.token(colon - 2), "let" | "const") {
            return true;
        }
        let mut head = colon - 1;
        while head > 0 {
            head -= 1;
            match self.tokens[head].kind {
                TokenKind::Punct('(') => return self.declaration_parameters(head),
                TokenKind::Punct(')' | ']' | '}') | TokenKind::Field('}') => {
                    let Some(&open) = self.pairs.get(&head) else {
                        return false;
                    };
                    head = open;
                }
                TokenKind::Punct('{' | '[' | ';') | TokenKind::Field('{') => return false,
                _ => {}
            }
        }
        false
    }

    pub fn annotation_at(&self, text: &str, start: usize) -> bool {
        let at = self.first(start);
        if self.type_tokens.contains(&at) {
            return true;
        }
        if self.complete {
            return false;
        }
        // A partial nested type may span several lines. Stop at any
        // expression, assignment, block or statement boundary.
        let mut right = start;
        for i in (0..at).rev() {
            let token = &self.tokens[i];
            if token.kind == TokenKind::Comment {
                continue;
            }
            if !matches!(self.token(i), "(" | "[" | "<" | ",")
                && !matches!(self.token(i + 1), ")" | "]" | ">" | ",")
                && text[token.span.end..right].contains(['\n', '\r'])
            {
                return false;
            }
            right = token.span.start;
            match self.token(i) {
                "->" => return true,
                ":" => return self.annotation_colon(i),
                "fn" | "&" | "." | "(" | ")" | "[" | "]" | "<" | ">" | "," => (),
                _ if token.kind == TokenKind::Ident => (),
                _ => return false,
            }
        }
        false
    }
}
