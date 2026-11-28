#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

use std::error::Error;
use std::env;
use std::os::raw::c_long;
use std::sync::OnceLock;

mod cli;

/// Return the calling thread's freed pages to the OS (see `AllocatorHooks`).
fn release_thread_memory() {
    // SAFETY: `mi_collect` only acts on the calling thread's own allocator state.
    unsafe { libmimalloc_sys::mi_collect(true) };
}

/// mimalloc's `mi_option_purge_delay`, which libmimalloc-sys doesn't name: how many
/// milliseconds freed memory waits before it's returned to the OS, 0 for at once.
const MI_OPTION_PURGE_DELAY: libmimalloc_sys::mi_option_t = 15;

/// The purge delay mimalloc started with, which `purge_promptly(false)` restores.
static USUAL_PURGE_DELAY: OnceLock<c_long> = OnceLock::new();

/// Return freed memory to the OS as soon as it's freed, or after mimalloc's usual
/// delay (see `AllocatorHooks`).
pub(crate) fn purge_promptly(promptly: bool) {
    // SAFETY: reading and setting an option is thread-safe.
    let usual = *USUAL_PURGE_DELAY.get_or_init(|| unsafe { libmimalloc_sys::mi_option_get(MI_OPTION_PURGE_DELAY) });
    unsafe { libmimalloc_sys::mi_option_set(MI_OPTION_PURGE_DELAY, if promptly { 0 } else { usual }) };
}

fn main() -> Result<(), Box<dyn Error + Sync + Send>> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .format_timestamp(None)
        .init();

    // --version: print the bare version string (consumed by sphinx-lua-ls for
    // version checks). Handled before clap so the output stays exactly the
    // version number, and so it works regardless of position in the args.
    if env::args().any(|a| a == "--version") {
        println!("{}", wowlua_ls::lsp::VERSION);
        return Ok(());
    }

    wowlua_ls::lsp::set_allocator_hooks(wowlua_ls::lsp::AllocatorHooks {
        release_thread_memory,
        purge_promptly,
    });
    cli::dispatch()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `MI_OPTION_PURGE_DELAY` names the purge delay in the mimalloc linked in:
    /// mimalloc 3's default for it is 1000 ms, and setting it reads back.
    #[test]
    fn purge_delay_option_is_the_purge_delay() {
        // SAFETY: reading and setting an option is thread-safe.
        if env::var_os("MIMALLOC_PURGE_DELAY").is_none() {
            assert_eq!(unsafe { libmimalloc_sys::mi_option_get(MI_OPTION_PURGE_DELAY) }, 1000);
        }
        let usual = unsafe { libmimalloc_sys::mi_option_get(MI_OPTION_PURGE_DELAY) };
        purge_promptly(true);
        assert_eq!(unsafe { libmimalloc_sys::mi_option_get(MI_OPTION_PURGE_DELAY) }, 0);
        purge_promptly(false);
        assert_eq!(unsafe { libmimalloc_sys::mi_option_get(MI_OPTION_PURGE_DELAY) }, usual);
    }
}
