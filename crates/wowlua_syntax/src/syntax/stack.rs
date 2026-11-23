//! Stack headroom for the recursive walks over syntax trees, IR expressions and
//! annotation types.
//!
//! A long expression chain (`a + b + ...`, `x == 1 or x == 2 or ...`,
//! `t.a.b.c...`) is a syntax tree as deep as the chain is long, and the parser,
//! the IR lowering, type resolution and the diagnostics all walk it recursively.
//! A stack overflow aborts the whole process, which no `catch_unwind` can stop,
//! and the threads doing that work have small stacks (1 MB for the main thread
//! on Windows, 2 MB for spawned threads). So every recursion whose depth follows
//! the input's nesting runs its recursive step through
//! [`ensure_sufficient_stack`], which moves onto a fresh heap-allocated stack
//! segment when the current one runs low. The parser bounds how deep a syntax
//! tree gets ([`super::parser::MAX_SYNTAX_DEPTH`]) and the annotation type parser
//! how deep a type does (`MAX_TYPE_DEPTH`), so the segments a walk over either
//! takes are bounded too.

/// Below this much remaining stack, the next recursive step gets a new segment.
/// Generous because one step can span several large frames, unoptimized ones
/// in debug builds especially.
const RED_ZONE: usize = 256 * 1024;

/// Size of each new stack segment.
const SEGMENT_SIZE: usize = 4 * 1024 * 1024;

/// Run `f`, first switching to a new stack segment if fewer than [`RED_ZONE`]
/// bytes of the current one remain. Wrap the recursive step of any walk whose
/// depth the input controls. Costs a comparison against the stack limit when
/// the stack has room.
#[inline]
pub fn ensure_sufficient_stack<R>(f: impl FnOnce() -> R) -> R {
    stacker::maybe_grow(RED_ZONE, SEGMENT_SIZE, f)
}
