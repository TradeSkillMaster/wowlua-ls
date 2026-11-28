//! Returning freed heap memory to the OS.
//!
//! The allocator caches freed pages per thread and purges them only as that thread
//! keeps allocating. The rayon workers behind the startup scan and the workspace warm
//! go idle as soon as they finish, so their scratch memory would otherwise stay
//! resident for the life of the server (~0.65 GB on wow-ui-source).
//!
//! It also keeps what's freed for a while (a second, for mimalloc) before returning
//! it, to hand it out again without asking the OS. While the server starts, that is
//! most of its memory beyond what it uses: each phase frees what the one before
//! built, and parsing and analyzing every file churns through many times the source,
//! more than a release between phases can catch. So from the stub join until the
//! initial warm lands, freed memory goes straight back ([`purge_promptly`]). Not
//! before, while the stubs decode: Ready waits on that one thread, and it would pay
//! for it at each of the buffers it grows. Not once the user types, even before the
//! warm lands: typing analyzes the file at every keystroke, which would pay for it
//! at each one.

use std::sync::OnceLock;

/// The allocator operations the server uses. The binary owns the global allocator,
/// so it supplies them; without them, these are no-ops.
pub struct AllocatorHooks {
    /// Return the calling thread's freed pages to the OS.
    pub release_thread_memory: fn(),
    /// Return freed memory to the OS as soon as it's freed (`true`), or after the
    /// allocator's usual delay.
    pub purge_promptly: fn(bool),
}

static HOOKS: OnceLock<AllocatorHooks> = OnceLock::new();

/// Register the allocator's operations (see [`AllocatorHooks`]).
pub fn set_allocator_hooks(hooks: AllocatorHooks) {
    let _ = HOOKS.set(hooks);
}

/// Run the release hook on every thread of `pool` (rayon's global pool when `None`)
/// and on the calling thread.
pub(super) fn release_memory(pool: Option<&rayon::ThreadPool>) {
    let Some(hooks) = HOOKS.get() else { return };
    let hook = hooks.release_thread_memory;
    match pool {
        Some(pool) => {
            pool.broadcast(|_| hook());
        }
        None => {
            rayon::broadcast(|_| hook());
        }
    }
    hook();
}

/// See [`AllocatorHooks::purge_promptly`].
pub(super) fn purge_promptly(promptly: bool) {
    if let Some(hooks) = HOOKS.get() {
        (hooks.purge_promptly)(promptly);
    }
}
