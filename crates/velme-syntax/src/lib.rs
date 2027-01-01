//! Velme syntax: source files, lexer and layout pass, tokens, keywords, parser and AST (`language/10`).
#![forbid(unsafe_code)]

pub mod ast;
mod builtin_type;
mod keyword;
mod lexer;
mod parser;
mod source;
mod token;

pub use builtin_type::BuiltinType;
pub use keyword::Keyword;
mod language_version;

pub use language_version::{Features, LANGUAGE_VERSION, LanguageVersion};
pub use lexer::{OneLine, lex, without_comments};
pub use parser::parse;
pub use source::SourceFile;
pub use token::{Punct, Token, TokenKind, Unit};
