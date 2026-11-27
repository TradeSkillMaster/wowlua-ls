pub mod lexer;
pub mod syntax_kind;
pub mod stack;

pub use syntax_kind::SyntaxKind;

pub mod tree;
pub mod parser;

// Re-export high-level syntax API types
pub use tree::{SyntaxNode, SyntaxToken, TextSize, TextRange, TokenAtOffset, NodeOrToken};

pub mod source_text;
pub use source_text::{read_source_file, read_text_file, UnreadableFile};
