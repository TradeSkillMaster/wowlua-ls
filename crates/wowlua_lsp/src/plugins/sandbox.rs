//! The Lua VM a plugin runs in.
//!
//! Plugins come from the workspace's own `.wowluarc.json`, so their code is as
//! untrusted as the addon being checked. Each plugin gets a VM of its own whose
//! environment is *built* from the allow-lists below, rather than the standard
//! library with dangerous names removed: nothing in it reaches the filesystem,
//! processes, bytecode (`loadstring`, `string.dump`), another environment
//! (`getfenv`/`setfenv`, `module`), or the registry. Coroutines are left out
//! too: mlua's hook only fires on the thread it was set on, so code running in
//! a coroutine would escape the CPU limit.
//!
//! Every call into plugin code runs under [`Budget`]: an instruction limit and a
//! wall-clock deadline, checked every [`HOOK_INTERVAL`] instructions and before
//! every function call (so before each C library call, whose own work the
//! instruction count can't see). Once either is exceeded it stays exceeded for
//! the rest of the call, so a `pcall` that catches the error gets no further
//! than its next call or instruction batch, and [`Sandbox::guarded`] reports the
//! call as failed whatever it returns. `xpcall` is replaced (see [`XPCALL`]):
//! Lua runs its message handler inside the call that raised the error, which
//! for the limit error is mlua's hook callback, where hooks are suppressed.
//!
//! The C functions whose single call could run for minutes are replaced:
//! pattern matching by the metered port in `pattern.rs`, `string.rep` by a
//! size-checked wrapper, `table.insert`/`table.remove` by wrappers charging the
//! elements they shift, and `table.sort`'s built-in comparison by a Lua one, so
//! that every comparison passes the hooks (5.1's quicksort is quadratic on
//! crafted input). The VM's memory is capped by mlua's allocator. A Rust panic
//! inside the VM (a bug in a Rust function, or mlua running out of reference slots
//! where it can't return an error) is caught, and the plugin's VM is never used
//! again.
//!
//! A Rust function that calls back into plugin code (a `gsub` replacement, a
//! metamethod) does so through [`reenter`], which caps how deeply those calls
//! nest: each level costs kilobytes of the host thread's stack, and Lua's own
//! limit (200 C calls) is enough to overflow a 2 MiB `check` worker.

use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use mlua::prelude::*;
use mlua::chunk::ChunkMode;
use mlua::debug::DebugEvent;
use mlua::{HookTriggers, LuaOptions, StdLib, VmState};

use super::pattern;

/// Instructions (plus pattern-matching steps) one call into a plugin may run.
pub(super) const INSTRUCTION_LIMIT: u64 = 1_000_000;
/// Wall-clock time one call into a plugin may take. A backstop for the work the
/// instruction count doesn't see (C library calls, plugin API queries); a plugin
/// within the instruction limit finishes far inside it.
pub(super) const TIME_LIMIT: Duration = Duration::from_secs(1);
/// Memory one plugin's VM may hold, across calls.
pub(super) const MEMORY_LIMIT: usize = 32 * 1024 * 1024;
/// Bytes of `print` output one call into a plugin may log.
const PRINT_LIMIT: usize = 16 * 1024;
/// What each `print` line costs beyond its text (the `[plugin] ` prefix and the
/// newline), so empty lines aren't free.
const PRINT_LINE_COST: usize = "[plugin] \n".len();
/// How deeply Rust functions may call back into plugin code (see [`reenter`]).
const MAX_REENTRY: usize = 20;
/// How often (in VM instructions) the count hook charges the budget. Small
/// enough that the instructions whose cost grows with their operands
/// (concatenation, string comparison) can't run far past the deadline.
const HOOK_INTERVAL: u32 = 100;

/// Base-library globals a plugin sees. `print`, `xpcall` and `_G` are added
/// separately.
const BASE_GLOBALS: &[&str] = &[
    "_VERSION", "assert", "error", "getmetatable", "ipairs", "next", "pairs", "pcall",
    "rawequal", "rawget", "rawset", "select", "setmetatable", "tonumber", "tostring",
    "type", "unpack",
];

/// `xpcall(f, handler)`, running `handler` after `f`'s stack has unwound.
///
/// Lua 5.1 calls the handler from inside the call that raised the error, before
/// unwinding. When that's the CPU limit's error, the raising call is mlua's
/// hook callback, and mlua suppresses hooks re-entered from it: the handler
/// would run with no limit at all. Without the `debug` library a handler can't
/// tell the difference, except that an error in the handler ends the `xpcall`
/// at once (as "error in error handling") instead of re-entering the handler
/// until the C stack runs out.
const XPCALL: &str = r##"
local pcall, select, unpack = ...
local function pack(...)
    return { n = select("#", ...), ... }
end
return function(f, handler)
    local results = pack(pcall(f))
    if results[1] then
        return unpack(results, 1, results.n)
    end
    local ok, value = pcall(handler, results[2])
    if ok then
        return false, value
    end
    return false, "error in error handling"
end
"##;

/// `string` functions copied from the C library as is. `find`, `match`,
/// `gmatch` and `gsub` come from `pattern.rs`; `rep` is wrapped.
const STRING_FUNCTIONS: &[&str] = &["byte", "char", "format", "len", "lower", "reverse", "sub", "upper"];
/// `table` functions copied from the C library as is. `insert`, `remove` and
/// `sort` are wrapped.
const TABLE_FUNCTIONS: &[&str] = &["concat", "foreach", "foreachi", "getn", "maxn"];

/// `table.sort(t, comp)`, comparing with Lua's `<` when no `comp` is given.
/// The C comparison runs inside the sort's own C call, where no hook can stop
/// it, and 5.1's quicksort makes O(n^2) of them on crafted input.
const SORT: &str = r#"
local sort = ...
local function less(a, b)
    return a < b
end
return function(t, comp)
    if comp == nil then
        comp = less
    end
    return sort(t, comp)
end
"#;
/// `math` minus `random`/`randomseed`: the C `rand` state they use is shared
/// by the whole process, and a lint result shouldn't depend on chance.
const MATH_FUNCTIONS: &[&str] = &[
    "abs", "acos", "asin", "atan", "atan2", "ceil", "cos", "cosh", "deg", "exp", "floor",
    "fmod", "frexp", "huge", "ldexp", "log", "log10", "max", "min", "mod", "modf", "pi",
    "pow", "rad", "sin", "sinh", "sqrt", "tan", "tanh",
];

/// Which limit a call exceeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Limit {
    Instructions = 1,
    Time = 2,
}

/// The CPU allowance of the current call into a plugin, shared by the VM hook,
/// the pattern matcher and `print`.
pub(super) struct Budget {
    origin: Instant,
    /// `TIME_LIMIT`, except in tests that aren't about time.
    time_limit: Duration,
    /// Nanoseconds after `origin` at which the current call runs out of time.
    deadline: AtomicU64,
    used: AtomicU64,
    /// The `Limit` exceeded during the current call, or 0.
    exceeded: AtomicU8,
    print_left: AtomicUsize,
    /// Rust functions currently calling back into plugin code.
    reentry: AtomicUsize,
}

impl Budget {
    fn new(time_limit: Duration) -> Self {
        Budget {
            origin: Instant::now(),
            time_limit,
            deadline: AtomicU64::new(0),
            used: AtomicU64::new(0),
            exceeded: AtomicU8::new(0),
            print_left: AtomicUsize::new(0),
            reentry: AtomicUsize::new(0),
        }
    }

    fn now(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX)
    }

    /// Start a fresh allowance for a new call.
    fn arm(&self) {
        let deadline = self.now().saturating_add(u64::try_from(self.time_limit.as_nanos()).unwrap_or(u64::MAX));
        self.deadline.store(deadline, Ordering::Relaxed);
        self.used.store(0, Ordering::Relaxed);
        self.exceeded.store(0, Ordering::Relaxed);
        self.print_left.store(PRINT_LIMIT, Ordering::Relaxed);
        self.reentry.store(0, Ordering::Relaxed);
    }

    /// The limit the current call exceeded, if any.
    pub(super) fn exceeded(&self) -> Option<Limit> {
        match self.exceeded.load(Ordering::Relaxed) {
            1 => Some(Limit::Instructions),
            2 => Some(Limit::Time),
            _ => None,
        }
    }

    fn message(&self, limit: Limit) -> String {
        match limit {
            Limit::Instructions => format!("plugin exceeded the instruction limit ({INSTRUCTION_LIMIT})"),
            Limit::Time => format!("plugin exceeded the time limit ({} ms)", self.time_limit.as_millis()),
        }
    }

    fn trip(&self, limit: Limit) -> LuaError {
        // Keep the first limit hit: it's the one the plugin ran into.
        let _ = self.exceeded.compare_exchange(0, limit as u8, Ordering::Relaxed, Ordering::Relaxed);
        LuaError::runtime(self.message(self.exceeded().unwrap_or(limit)))
    }

    /// Fails if the call has exceeded a limit, or has just run out of time.
    pub(super) fn check(&self) -> LuaResult<()> {
        if let Some(limit) = self.exceeded() {
            return Err(self.trip(limit));
        }
        if self.now() > self.deadline.load(Ordering::Relaxed) {
            return Err(self.trip(Limit::Time));
        }
        Ok(())
    }

    /// Charge `n` instructions' worth of work to the current call.
    pub(super) fn charge(&self, n: u64) -> LuaResult<()> {
        let used = self.used.fetch_add(n, Ordering::Relaxed).saturating_add(n);
        if used > INSTRUCTION_LIMIT {
            return Err(self.trip(Limit::Instructions));
        }
        self.check()
    }

    /// Take up to `wanted` bytes of the call's `print` allowance; returns how
    /// many were granted.
    fn take_print(&self, wanted: usize) -> usize {
        let mut left = self.print_left.load(Ordering::Relaxed);
        loop {
            let granted = wanted.min(left);
            match self.print_left.compare_exchange(left, left - granted, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => return granted,
                Err(actual) => left = actual,
            }
        }
    }
}

/// One plugin's VM.
pub(super) struct Sandbox {
    lua: Lua,
    env: LuaTable,
    budget: Arc<Budget>,
    /// A Rust panic escaped a call into the VM; it's not used again.
    crashed: AtomicBool,
}

impl Sandbox {
    pub(super) fn new() -> LuaResult<Self> {
        Self::with_time_limit(TIME_LIMIT)
    }

    fn with_time_limit(time_limit: Duration) -> LuaResult<Self> {
        // Only the libraries the allow-lists draw from; mlua always opens the
        // base library, whose dangerous functions never reach the environment.
        // `pcall` and `xpcall` re-raise a Rust panic instead of letting plugin
        // code carry on in a VM that panicked.
        let lua = Lua::new_with(
            StdLib::STRING | StdLib::TABLE | StdLib::MATH,
            LuaOptions::new().catch_rust_panics(false),
        )?;
        let budget = Arc::new(Budget::new(time_limit));
        // For `reenter`, which the plugin API reaches through `&Lua`.
        lua.set_app_data(budget.clone());
        let env = build_environment(&lua, &budget)?;
        lua.set_memory_limit(MEMORY_LIMIT)?;
        Ok(Sandbox { lua, env, budget, crashed: AtomicBool::new(false) })
    }

    /// Whether a Rust panic escaped a call into this VM.
    pub(super) fn crashed(&self) -> bool {
        self.crashed.load(Ordering::Relaxed)
    }

    /// Compile and run a plugin file's top-level chunk in the plugin
    /// environment, returning what it returns. Call inside [`guarded`](Self::guarded).
    pub(super) fn eval_chunk(&self, source: &[u8], name: &str) -> LuaResult<LuaValue> {
        self.lua
            .load(source)
            .set_name(name)
            // Never bytecode: Lua 5.1 doesn't verify it, so a crafted binary
            // chunk corrupts memory. mlua accepts one unless told otherwise.
            .set_mode(ChunkMode::Text)
            .set_environment(self.env.clone())
            .eval()
    }

    /// Install the hook charging the budget. Re-setting it also restarts the VM's
    /// own instruction countdown.
    fn set_hook(&self) -> LuaResult<()> {
        let budget = self.budget.clone();
        // mlua allocates the hook in the VM: lift the memory limit, so a VM that
        // is full still gets it. No plugin code runs meanwhile.
        self.lua.set_memory_limit(0)?;
        let set = self.lua.set_hook(
            HookTriggers::new().on_calls().every_nth_instruction(HOOK_INTERVAL),
            move |_, debug| {
                match debug.event() {
                    DebugEvent::Count => budget.charge(u64::from(HOOK_INTERVAL))?,
                    _ => budget.check()?,
                }
                Ok(VmState::Continue)
            },
        );
        self.lua.set_memory_limit(MEMORY_LIMIT)?;
        set
    }

    /// Run `f`, which calls into plugin code, under a fresh CPU budget. Fails
    /// with the exceeded limit if the call ran past one, even if the plugin
    /// caught the error and returned normally.
    pub(super) fn guarded<R>(&self, f: impl FnOnce(&Lua) -> LuaResult<R>) -> Result<R, String> {
        if self.crashed() {
            return Err("plugin VM is unusable after a crash".into());
        }
        self.budget.arm();
        // Never run plugin code without the hook.
        self.set_hook().map_err(|e| describe_error(&e))?;
        let result = match panic::catch_unwind(AssertUnwindSafe(|| f(&self.lua))) {
            Ok(result) => result,
            Err(payload) => {
                self.crashed.store(true, Ordering::Relaxed);
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|s| s.to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                return Err(format!("plugin crashed its Lua VM: {message}"));
            }
        };
        // A C call can run past the deadline with no hook firing after it.
        let _ = self.budget.check();
        if let Some(limit) = self.budget.exceeded() {
            return Err(self.budget.message(limit));
        }
        result.map_err(|e| describe_error(&e))
    }
}

/// Run `call`, in which a Rust function calls back into plugin code, unless
/// such calls are already nested `MAX_REENTRY` deep.
pub(super) fn reenter<R>(lua: &Lua, call: impl FnOnce() -> LuaResult<R>) -> LuaResult<R> {
    let Some(budget) = lua.app_data_ref::<Arc<Budget>>().map(|b| Arc::clone(&b)) else {
        return call();
    };
    struct Exit(Arc<Budget>);
    impl Drop for Exit {
        fn drop(&mut self) {
            self.0.reentry.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let depth = budget.reentry.fetch_add(1, Ordering::Relaxed) + 1;
    let _exit = Exit(budget);
    if depth > MAX_REENTRY {
        return Err(LuaError::runtime("plugin callbacks nested too deeply"));
    }
    call()
}

/// Run `build`, which turns query results into Lua values, with mlua's memory
/// limit lifted.
///
/// While a limit is set, mlua makes every table and string operation a
/// protected call, which made building a large result (the workspace's event
/// declarations, on every file) several times slower than the plugin code that
/// used it. `build` must not run plugin code (no `get`/`set` on a table a plugin
/// supplied). It may only start while the VM is within its limit, so a VM ends
/// up at most one query result over it, and the plugin's next allocation fails.
pub(super) fn build_unmetered<R>(lua: &Lua, build: impl FnOnce() -> LuaResult<R>) -> LuaResult<R> {
    struct Restore<'a>(&'a Lua);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            let _ = self.0.set_memory_limit(MEMORY_LIMIT);
        }
    }
    if lua.used_memory() > MEMORY_LIMIT {
        return Err(LuaError::MemoryError("not enough memory".into()));
    }
    lua.set_memory_limit(0)?;
    let _restore = Restore(lua);
    build()
}

/// A plugin error as logged: a memory error names the limit, anything else is
/// mlua's message.
fn describe_error(e: &LuaError) -> String {
    fn is_memory_error(e: &LuaError) -> bool {
        match e {
            LuaError::MemoryError(_) => true,
            LuaError::CallbackError { cause, .. } => is_memory_error(cause),
            LuaError::WithContext { cause, .. } => is_memory_error(cause),
            _ => false,
        }
    }
    if is_memory_error(e) {
        format!("plugin exceeded the memory limit ({} MiB)", MEMORY_LIMIT / (1024 * 1024))
    } else {
        e.to_string()
    }
}

fn build_environment(lua: &Lua, budget: &Arc<Budget>) -> LuaResult<LuaTable> {
    let globals = lua.globals();
    let env = lua.create_table()?;
    for &name in BASE_GLOBALS {
        env.raw_set(name, lookup::<LuaValue>(lua, &globals, name)?)?;
    }

    let string_lib: LuaTable = globals.raw_get("string")?;
    let string = copy_functions(lua, &string_lib, STRING_FUNCTIONS)?;
    pattern::install(lua, &string, budget)?;
    string.raw_set("rep", guarded_rep(lua, lookup(lua, &string_lib, "rep")?)?)?;
    env.raw_set("string", &string)?;
    let table_lib: LuaTable = globals.raw_get("table")?;
    let table = copy_functions(lua, &table_lib, TABLE_FUNCTIONS)?;
    table.raw_set("insert", charged_insert(lua, lookup(lua, &table_lib, "insert")?, budget)?)?;
    table.raw_set("remove", charged_remove(lua, lookup(lua, &table_lib, "remove")?, budget)?)?;
    let sort: LuaFunction = trusted_chunk(lua, SORT, "=table.sort")?.call(lookup::<LuaFunction>(lua, &table_lib, "sort")?)?;
    table.raw_set("sort", sort)?;
    env.raw_set("table", table)?;
    env.raw_set("math", copy_functions(lua, &globals.raw_get("math")?, MATH_FUNCTIONS)?)?;
    env.raw_set("print", print_function(lua, budget)?)?;
    let xpcall: LuaFunction = trusted_chunk(lua, XPCALL, "=xpcall")?
        .call((
            lookup::<LuaFunction>(lua, &globals, "pcall")?,
            lookup::<LuaFunction>(lua, &globals, "select")?,
            lookup::<LuaFunction>(lua, &globals, "unpack")?,
        ))?;
    env.raw_set("xpcall", xpcall)?;
    env.raw_set("_G", &env)?;

    // `s:find(...)` looks methods up through the string metatable, whose
    // `__index` is the C library table (with `dump`): point it at ours.
    let getmetatable: LuaFunction = lookup(lua, &globals, "getmetatable")?;
    let string_meta: LuaTable = getmetatable.call("")?;
    string_meta.raw_set("__index", &string)?;

    // Nothing plugin code can reach refers to the VM's own globals table any
    // more, but empty it anyway, so a C function that reads globals finds none.
    let names: Vec<LuaValue> = globals.pairs::<LuaValue, LuaValue>().map(|kv| kv.map(|(k, _)| k)).collect::<LuaResult<_>>()?;
    for name in names {
        globals.raw_set(name, LuaNil)?;
    }
    Ok(env)
}

/// A chunk of this module's own Lua, with an empty environment: it reaches
/// nothing but what it's called with.
pub(super) fn trusted_chunk(lua: &Lua, source: &str, name: &str) -> LuaResult<LuaFunction> {
    lua.load(source)
        .set_name(name)
        .set_mode(ChunkMode::Text)
        .set_environment(lua.create_table()?)
        .into_function()
}

fn lookup<T: FromLua>(lua: &Lua, table: &LuaTable, name: &str) -> LuaResult<T> {
    match table.raw_get::<LuaValue>(name)? {
        LuaNil => Err(LuaError::runtime(format!("sandbox: missing library value '{name}'"))),
        value => T::from_lua(value, lua),
    }
}

fn copy_functions(lua: &Lua, library: &LuaTable, names: &[&str]) -> LuaResult<LuaTable> {
    let copy = lua.create_table()?;
    for &name in names {
        copy.raw_set(name, lookup::<LuaValue>(lua, library, name)?)?;
    }
    Ok(copy)
}

/// `string.rep(s, n)`, refusing a result over the memory limit before building
/// it. Lua 5.1 loops `n` times even when `s` is empty, so `string.rep("", 2^31 - 1)`
/// runs for seconds without allocating anything the memory limit could stop.
fn guarded_rep(lua: &Lua, original: LuaFunction) -> LuaResult<LuaFunction> {
    lua.create_function(move |lua, args: LuaMultiValue| {
        let len = match args.front() {
            Some(v) => lua.coerce_string(v.clone())?.map(|s| s.as_bytes().len()),
            None => None,
        };
        let count = match args.get(1) {
            Some(v) => lua.coerce_number(v.clone())?.map(c_int),
            None => None,
        };
        if let (Some(len), Some(count)) = (len, count) {
            if count <= 0 || len == 0 {
                return original.call::<LuaMultiValue>((args.front().cloned(), 0));
            }
            if len.saturating_mul(count as usize) > MEMORY_LIMIT {
                return Err(LuaError::MemoryError("resulting string too large".into()));
            }
        }
        original.call::<LuaMultiValue>(args)
    })
}

/// Lua 5.1's `luaL_checkint`/`luaL_optint` on a number: truncate to an
/// integer, then to a C int.
fn c_int(n: f64) -> i64 {
    i64::from(n as i64 as i32)
}

/// `table.insert(t, [pos,] v)`, charging the elements it shifts first. 5.1
/// moves them one at a time inside the C call, and bounds neither `pos`
/// (`table.insert({}, -2^31, v)` shifts 2^31 times) nor `#t` (a border found
/// by binary search, which a few dozen sparse keys can put in the billions).
fn charged_insert(lua: &Lua, original: LuaFunction, budget: &Arc<Budget>) -> LuaResult<LuaFunction> {
    let budget = budget.clone();
    lua.create_function(move |lua, args: LuaMultiValue| {
        if let (3, Some(LuaValue::Table(t))) = (args.len(), args.front())
            && let Some(pos) = lua.coerce_number(args[1].clone())?
        {
            let end = c_int(t.raw_len() as f64) + 1;
            let pos = c_int(pos);
            if pos < end {
                budget.charge((end - pos) as u64)?;
            }
        }
        original.call::<LuaMultiValue>(args)
    })
}

/// `table.remove(t [, pos])`, charging the elements it shifts first (see
/// [`charged_insert`]).
fn charged_remove(lua: &Lua, original: LuaFunction, budget: &Arc<Budget>) -> LuaResult<LuaFunction> {
    let budget = budget.clone();
    lua.create_function(move |lua, args: LuaMultiValue| {
        if let Some(LuaValue::Table(t)) = args.front() {
            let end = c_int(t.raw_len() as f64);
            let pos = match args.get(1) {
                None | Some(LuaNil) => Some(end),
                Some(v) => lua.coerce_number(v.clone())?.map(c_int),
            };
            if let Some(pos) = pos
                && 1 <= pos
                && pos <= end
            {
                budget.charge((end - pos) as u64)?;
            }
        }
        original.call::<LuaMultiValue>(args)
    })
}

/// `print`, logging through `log::info!` within the call's output allowance.
fn print_function(lua: &Lua, budget: &Arc<Budget>) -> LuaResult<LuaFunction> {
    let budget = budget.clone();
    lua.create_function(move |lua, args: LuaMultiValue| {
        let room = budget.print_left.load(Ordering::Relaxed);
        if room == 0 {
            return Ok(());
        }
        let mut line = String::new();
        for (i, value) in args.iter().enumerate() {
            if line.len() >= room {
                break;
            }
            if i > 0 {
                line.push('\t');
            }
            match value {
                LuaValue::String(s) => {
                    let bytes = s.as_bytes();
                    line.push_str(&String::from_utf8_lossy(&bytes[..bytes.len().min(room)]));
                }
                // Lua's `%.14g`, as `tostring` prints numbers.
                number @ (LuaValue::Integer(_) | LuaValue::Number(_)) => {
                    if let Some(text) = lua.coerce_string(number.clone())? {
                        line.push_str(&text.to_string_lossy());
                    }
                }
                // `__tostring` is plugin code.
                other => match reenter(lua, || other.to_string()) {
                    Ok(text) => line.push_str(&text),
                    Err(_) => line.push_str(&format!("<{}>", other.type_name())),
                },
            }
        }
        let granted = budget.take_print(line.len() + PRINT_LINE_COST);
        let mut cut = granted.saturating_sub(PRINT_LINE_COST).min(line.len());
        while !line.is_char_boundary(cut) {
            cut -= 1;
        }
        line.truncate(cut);
        if budget.print_left.load(Ordering::Relaxed) == 0 {
            log::info!("[plugin] {line} [print output limit reached; the rest of this call's output is dropped]");
        } else {
            log::info!("[plugin] {line}");
        }
        Ok(())
    })
}

#[cfg(test)]
impl Sandbox {
    /// A sandbox whose time limit a slow or busy test machine won't reach, for
    /// tests that aren't about time.
    pub(super) fn for_tests() -> Self {
        Self::with_time_limit(Duration::from_secs(600)).expect("sandbox")
    }

    pub(super) fn env(&self) -> &LuaTable {
        &self.env
    }

    /// Give plugin code a `boom()` that panics, as a bug in a Rust function
    /// would.
    #[cfg(test)]
    pub(super) fn add_panicking_function(&self) {
        let boom = self.lua.create_function(|_, ()| -> LuaResult<()> { panic!("boom") }).unwrap();
        self.env.raw_set("boom", boom).unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collections::HashSet;

    /// Evaluate `source` as a plugin chunk under a fresh budget.
    fn eval(sandbox: &Sandbox, source: &str) -> Result<LuaValue, String> {
        sandbox.guarded(|_| sandbox.eval_chunk(source.as_bytes(), "=test"))
    }

    /// Evaluate `source` in a new sandbox; the result as a string (the VM
    /// doesn't outlive the call, so neither can a Lua value).
    fn eval_new(source: &str) -> Result<String, String> {
        let sandbox = Sandbox::for_tests();
        eval(&sandbox, source).map(|v| match v {
            LuaValue::String(s) => s.to_string_lossy(),
            other => other.to_string().unwrap(),
        })
    }

    fn keys(table: &LuaTable) -> HashSet<String> {
        table.pairs::<String, LuaValue>().map(|kv| kv.expect("string key").0).collect()
    }

    fn names(list: &[&str], extra: &[&str]) -> HashSet<String> {
        list.iter().chain(extra).map(|s| s.to_string()).collect()
    }

    #[test]
    fn environment_is_exactly_the_allow_list() {
        let sandbox = Sandbox::for_tests();
        let env = sandbox.env();
        assert_eq!(keys(env), names(BASE_GLOBALS, &["print", "xpcall", "_G", "string", "table", "math"]));
        assert_eq!(
            keys(&env.get::<LuaTable>("string").unwrap()),
            names(STRING_FUNCTIONS, &["find", "match", "gmatch", "gsub", "rep"]),
        );
        assert_eq!(keys(&env.get::<LuaTable>("table").unwrap()), names(TABLE_FUNCTIONS, &["insert", "remove", "sort"]));
        assert_eq!(keys(&env.get::<LuaTable>("math").unwrap()), names(MATH_FUNCTIONS, &[]));
    }

    #[test]
    fn escape_routes_are_unreachable() {
        let reachable = eval_new(r#"
            local found = {}
            for _, name in ipairs({
                "package", "io", "os", "debug", "require", "module", "load", "loadstring",
                "loadfile", "dofile", "getfenv", "setfenv", "newproxy", "collectgarbage",
                "gcinfo", "coroutine",
            }) do
                if _G[name] ~= nil then found[#found + 1] = name end
            end
            if string.dump ~= nil then found[#found + 1] = "string.dump" end
            if ("").dump ~= nil then found[#found + 1] = '("").dump' end
            if getmetatable("").__index.dump ~= nil then found[#found + 1] = "string metatable dump" end
            if math.random ~= nil then found[#found + 1] = "math.random" end
            if string.gfind ~= nil then found[#found + 1] = "string.gfind" end
            if ("").rep ~= string.rep or ("").find ~= string.find then
                found[#found + 1] = "string methods bypass the sandbox table"
            end
            return table.concat(found, ", ")
        "#);
        assert_eq!(reachable.unwrap(), "");
    }

    #[test]
    fn binary_chunks_are_rejected() {
        let reference = Lua::new();
        let bytecode: LuaString = reference.load("return string.dump(function() return 42 end)").eval().unwrap();
        let bytecode = bytecode.as_bytes().to_vec();
        // Real bytecode, which a VM without the mode check would run.
        assert_eq!(reference.load(&bytecode[..]).eval::<i64>().unwrap(), 42);
        let sandbox = Sandbox::for_tests();
        let err = sandbox.guarded(|_| sandbox.eval_chunk(&bytecode, "=test")).unwrap_err();
        assert!(err.contains("binary"), "expected a binary-chunk error, got: {err}");
    }

    #[test]
    fn instruction_limit_survives_pcall() {
        for source in [
            // Catch it and carry on to a normal return.
            r#"pcall(function() while true do end end) return "survived""#,
            // Catch it on every iteration of an outer loop.
            r#"while true do pcall(function() while true do end end) end"#,
            // Nested protection.
            r#"pcall(pcall, function() while true do end end) return "survived""#,
            // An error handler that tries to keep going.
            r#"xpcall(function() while true do end end, function() while true do end end) return 1"#,
            // A loop with no calls after the catch.
            r#"pcall(function() while true do end end) local n = 0 while true do n = n + 1 end"#,
        ] {
            let err = eval_new(source).unwrap_err();
            assert!(err.contains("instruction limit"), "{source}: {err}");
        }
    }

    #[test]
    fn xpcall_keeps_its_results() {
        let result = eval_new(r#"
            local function fail() error({ code = 7 }) end
            local a = { xpcall(function() return 1, nil, 3 end, print) }
            local ok, handled = xpcall(fail, function(e) return "handled " .. e.code end)
            local ok2, nested = xpcall(fail, function() error("again") end)
            return table.concat({ tostring(a[1]), tostring(a[2]), tostring(a[3]), tostring(a[4]),
                tostring(ok), handled, tostring(ok2), nested }, " ")
        "#).unwrap();
        assert_eq!(result, "true 1 nil 3 false handled 7 false error in error handling");
    }

    #[test]
    fn instruction_limit_is_per_call() {
        let sandbox = Sandbox::for_tests();
        // Each call runs about 60% of the limit; the second must not inherit
        // the first's count.
        let body = "local n = 0 for i = 1, 150000 do n = n + i end return n";
        assert!(eval(&sandbox, body).is_ok());
        assert!(eval(&sandbox, body).is_ok());
        assert!(eval(&sandbox, &body.replace("150000", "600000")).is_err());
    }

    #[test]
    fn backtracking_patterns_hit_the_instruction_limit() {
        for source in [
            r#"return string.find(("a"):rep(40), ("a*"):rep(40) .. "b")"#,
            r#"return (("a"):rep(40)):match(("a-"):rep(40) .. "b")"#,
            r#"return string.gsub(("a"):rep(40), ("a*"):rep(40) .. "b", "")"#,
            r#"for m in string.gmatch(("a"):rep(40), ("a*"):rep(40) .. "b") do end"#,
            // Quadratic rather than exponential, on a long subject.
            r#"return string.find(("a"):rep(200000), ".-b")"#,
            r#"return string.find(("a"):rep(1000000), ("a"):rep(1000) .. "b", 1, true)"#,
        ] {
            let err = eval_new(source).unwrap_err();
            assert!(err.contains("instruction limit"), "{source}: {err}");
        }
    }

    #[test]
    fn deep_patterns_fail_instead_of_overflowing_the_stack() {
        // One recursion level per `?` item: 5.1 overflows the C stack here.
        let err = eval_new(r#"return string.find(("a"):rep(5000), ("a?"):rep(5000))"#).unwrap_err();
        assert!(err.contains("pattern too complex"), "{err}");
    }

    #[test]
    fn string_rep_is_bounded() {
        let start = Instant::now();
        // 5.1 loops 2^31 times here without allocating anything.
        assert_eq!(eval_new(r#"return #string.rep("", 2^31 - 1)"#).unwrap(), "0");
        assert!(start.elapsed() < Duration::from_secs(1), "took {:?}", start.elapsed());
        let err = eval_new(r#"return string.rep("x", 2^30)"#).unwrap_err();
        assert!(err.contains("memory limit"), "{err}");
        assert_eq!(eval_new(r#"return ("ab"):rep(3) .. ("x"):rep(0) .. ("x"):rep(-1)"#).unwrap(), "ababab");
    }

    #[test]
    fn memory_limit_holds() {
        let err = eval_new(r#"
            local s, t = ("x"):rep(1024 * 1024), {}
            for i = 1, 100 do t[i] = s .. i end
        "#).unwrap_err();
        assert!(err.contains("memory limit"), "{err}");

        // Catching the error doesn't buy more memory.
        let sandbox = Sandbox::for_tests();
        let caught = eval(&sandbox, r#"
            local s, t, failures = ("x"):rep(1024 * 1024), {}, 0
            for i = 1, 100 do
                if not pcall(function() t[#t + 1] = s .. i end) then failures = failures + 1 end
            end
            return failures
        "#).unwrap();
        assert!(caught.as_i64().unwrap() > 0);
        assert!(sandbox.lua.used_memory() <= MEMORY_LIMIT);
    }

    #[test]
    fn time_limit_bounds_work_the_instruction_count_misses() {
        // A few hundred thousand instructions, each copying megabytes.
        for source in [
            r#"local s = ("x"):rep(4 * 1024 * 1024) for i = 1, 100000 do local t = s .. "y" end"#,
            r#"for i = 1, 100000 do local t = string.rep("x", 4 * 1024 * 1024) end"#,
        ] {
            let start = Instant::now();
            let err = eval(&Sandbox::new().unwrap(), source).unwrap_err();
            assert!(err.contains("time limit"), "{source}: {err}");
            assert!(start.elapsed() < TIME_LIMIT * 5, "{source}: took {:?}", start.elapsed());
        }
    }

    #[test]
    fn print_output_is_capped() {
        let sandbox = Sandbox::for_tests();
        // 300 calls of 20 KB each would log 6 MB.
        assert!(eval(&sandbox, r#"local s = ("x"):rep(20000) for i = 1, 300 do print(s, {}, i) end"#).is_ok());
        assert_eq!(sandbox.budget.print_left.load(Ordering::Relaxed), 0);
        // The allowance is per call.
        assert!(eval(&sandbox, "print('again')").is_ok());
        assert_eq!(sandbox.budget.print_left.load(Ordering::Relaxed), PRINT_LIMIT - "again".len() - PRINT_LINE_COST);
        // Empty lines cost their prefix and newline: 100,000 of them would be
        // 100,000 log lines.
        assert!(eval(&sandbox, "for i = 1, 100000 do print() end").is_ok());
        assert_eq!(sandbox.budget.print_left.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn time_limit_is_checked_when_the_call_returns() {
        // A long C call can be the last thing a run does, with no hook after it
        // to notice the deadline passed.
        let sandbox = Sandbox::with_time_limit(Duration::from_millis(10)).unwrap();
        let err = sandbox.guarded(|_| {
            std::thread::sleep(Duration::from_millis(50));
            Ok(())
        });
        assert!(err.unwrap_err().contains("time limit"));
    }

    #[test]
    fn table_shifts_are_charged() {
        // A constructor keeps these keys in the hash part, where `#t`'s search
        // doubles through them to a border at 671,088,640.
        let sparse: String = (0..28).map(|i| format!("[{}] = true, ", 5u64 << i)).collect();
        let sparse = format!("local t = {{ 1, 2, 3, 4, {sparse}}} assert(#t == 671088640)");
        for source in [
            // 5.1 shifts from #t + 1 down to any position, however negative.
            "table.insert({}, -2^31 + 1, true)".to_string(),
            format!("{sparse} table.insert(t, 1, true)"),
            format!("{sparse} table.remove(t, 1)"),
        ] {
            let err = eval_new(&source).unwrap_err();
            assert!(err.contains("instruction limit"), "{source}: {err}");
        }
        let result = eval_new(r##"
            local t = { 1, 2, 3 }
            table.insert(t, 2, "x")
            table.insert(t, "y")
            local removed = table.remove(t, 1)
            local last = table.remove(t)
            table.insert(t, 10, "z")
            return table.concat(t, ",", 1, 3) .. " " .. removed .. " " .. last .. " " .. t[10]
                .. " " .. select("#", table.remove({})) .. " " .. tostring(pcall(table.insert, {}, 1, 2, 3))
        "##).unwrap();
        assert_eq!(result, "x,2,3 1 y z 0 false");
    }

    #[test]
    fn sort_comparisons_pass_the_hooks() {
        // About 100,000 * 17 comparisons: each one now a Lua call, so the
        // instruction limit stops what used to run inside one C call.
        let err = eval_new("local t = {} for i = 1, 100000 do t[i] = (i * 7919) % 100003 end table.sort(t)").unwrap_err();
        assert!(err.contains("instruction limit"), "{err}");
        let result = eval_new(r#"
            local nums, words = { 3, 1, 2 }, { "b", "c", "a" }
            table.sort(nums)
            table.sort(words, function(a, b) return a > b end)
            local mixed = pcall(table.sort, { 1, "a" })
            local bad = pcall(table.sort, { 1, 2 }, false)
            return table.concat(nums, ",") .. " " .. table.concat(words, ",") .. " " .. tostring(mixed) .. " " .. tostring(bad)
        "#).unwrap();
        assert_eq!(result, "1,2,3 c,b,a false false");
    }

    #[test]
    fn a_rust_panic_disables_the_vm() {
        // A panic in a Rust function; a plugin's `pcall` must not swallow it
        // and carry on.
        for source in ["boom()", "pcall(boom) return 'survived'"] {
            let sandbox = Sandbox::for_tests();
            sandbox.add_panicking_function();
            let err = eval(&sandbox, source).unwrap_err();
            assert!(err.contains("crashed"), "{source}: {err}");
            assert!(sandbox.crashed());
            assert!(eval(&sandbox, "return 1").unwrap_err().contains("unusable"));
        }
    }

    #[test]
    fn running_out_of_references_is_an_error() {
        // A Lua 5.1 state holds ~8000 references. mlua reports running out as
        // an ordinary error, and the VM goes on working.
        let sandbox = Sandbox::for_tests();
        let err = eval(&sandbox, "local t = {} for i = 1, 7999 do t[i] = {} end print(unpack(t))").unwrap_err();
        assert!(err.contains("stack overflow"), "{err}");
        assert!(!sandbox.crashed());
        assert!(eval(&sandbox, "local t = { {}, {} } print(unpack(t)) return 1").is_ok());
    }

    #[test]
    fn a_full_vm_still_runs_under_the_cpu_limit() {
        let sandbox = Sandbox::for_tests();
        // Compiled while there is room for it.
        let spin = sandbox
            .guarded(|lua| {
                let chunk = sandbox.eval_chunk(b"return function() while true do end end", "=test")?;
                LuaFunction::from_lua(chunk, lua)
            })
            .unwrap();
        // Fill the VM with small tables it keeps, up to its memory limit, over
        // as many calls as the instruction limit makes that take.
        loop {
            let err = eval(&sandbox, "while true do kept = { kept } end").unwrap_err();
            if err.contains("memory limit") {
                break;
            }
            assert!(err.contains("instruction limit"), "{err}");
        }
        let err = sandbox.guarded(|_| spin.call::<()>(())).unwrap_err();
        assert!(err.contains("instruction limit"), "{err}");
    }

    #[test]
    fn nested_library_callbacks_fit_a_worker_stack() {
        // `check` runs plugins on rayon workers (2 MiB stacks). Recursing
        // through Rust-implemented functions until Lua's C-call limit stops it
        // must fail with a Lua error, not overflow the thread's stack.
        let source = r#"
            local function deep(n)
                return (string.gsub("x", "x", function() return deep(n + 1) end))
            end
            local ok, err = pcall(deep, 0)
            local function deep_match(n)
                for w in string.gmatch("x", "x") do deep_match(n + 1) end
            end
            local ok2 = pcall(deep_match, 0)
            local function deep_sort(n)
                table.sort({ 2, 1 }, function(a, b) deep_sort(n + 1) return a < b end)
            end
            local ok3 = pcall(deep_sort, 0)
            local mt = {}
            mt.__tostring = function(t) print(setmetatable({}, mt)) return "" end
            local ok4 = pcall(print, setmetatable({}, mt))
            return table.concat({ tostring(ok), tostring(err), tostring(ok2), tostring(ok3), tostring(ok4) }, " ")
        "#;
        let result = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(move || eval_new(source))
            .unwrap()
            .join()
            .unwrap();
        let result = result.unwrap();
        // `print` swallows a failing `__tostring`, so its nesting just ends.
        assert!(result.starts_with("false "), "{result}");
        assert!(result.contains("plugin callbacks nested too deeply"), "{result}");
        assert!(result.ends_with(" false false true"), "{result}");
    }

    #[test]
    fn standard_library_still_works() {
        let result = eval_new(r##"
            local t = {}
            for w in ("b c a"):gmatch("%a") do table.insert(t, w) end
            table.sort(t)
            local s = string.format("%s=%d", table.concat(t, ","), math.floor(math.max(1.5, 2.5)))
            local mt = setmetatable({}, { __index = function(_, k) return k .. "!" end })
            local ok, err = pcall(error, "boom")
            return s .. " " .. mt.x .. " " .. tostring(ok) .. " " .. err .. " " .. select("#", unpack({1, 2, 3}))
        "##).unwrap();
        assert_eq!(result, "a,b,c=2 x! false boom 3");
    }
}
