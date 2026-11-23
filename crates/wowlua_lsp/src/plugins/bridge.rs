//! Lua UserData bridge types.
//!
//! Every object a plugin receives during `run(ctx)` holds an [`Arc<RunScope>`]
//! plus indices into the file's [`AnalysisSnapshot`], and reads its properties
//! from the snapshot when the plugin asks for them. The engine empties the
//! scope when the run ends: an object a plugin keeps in a global can't hold a
//! file's snapshot in memory, or emit diagnostics, after its run, and no object
//! owns heap data beyond the userdata the VM's memory limit counts.

use std::sync::{Arc, Mutex, PoisonError};

use lsp_types::DiagnosticSeverity;
use mlua::prelude::*;

use crate::lsp::uri::abs_path_to_uri;
use crate::types::*;
use super::PluginDiagnostic;
use super::query::{self, AnalysisSnapshot, FieldAccessSite, LiteralValue};
use super::sandbox::{build_unmetered, reenter};

/// Diagnostics one run of a plugin may emit; the rest are dropped.
pub(super) const MAX_DIAGNOSTICS: usize = 1000;
/// Bytes of a diagnostic message kept; the rest is cut.
pub(super) const MAX_MESSAGE_BYTES: usize = 4096;

// ── RunScope ────────────────────────────────────────────────────────────────────

/// What one `run(ctx)` call can reach, until the engine [`finish`](Self::finish)es it.
pub(super) struct RunScope(Mutex<Option<RunData>>);

pub(super) struct RunData {
    pub(super) snap: Arc<AnalysisSnapshot>,
    #[allow(dead_code)] // reserved for future text-based queries
    pub(super) source: String,
    pub(super) file_uri: String,
    pub(super) file_name: String,
    pub(super) plugin_code: String,
    pub(super) diags: Vec<PluginDiagnostic>,
    /// Diagnostics dropped past `MAX_DIAGNOSTICS`.
    pub(super) dropped: usize,
}

impl RunScope {
    pub(super) fn new(data: RunData) -> Arc<Self> {
        Arc::new(RunScope(Mutex::new(Some(data))))
    }

    /// End the run: what it emitted, and every object from it stops working.
    pub(super) fn finish(&self) -> Option<RunData> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    fn with<R>(&self, f: impl FnOnce(&mut RunData) -> R) -> LuaResult<R> {
        match self.0.lock().unwrap_or_else(PoisonError::into_inner).as_mut() {
            Some(data) => Ok(f(data)),
            None => Err(LuaError::runtime(
                "plugin objects can only be used during the run(ctx) call that produced them",
            )),
        }
    }

    fn snap(&self) -> LuaResult<Arc<AnalysisSnapshot>> {
        self.with(|data| data.snap.clone())
    }
}

/// A lookup by index that found nothing; the indices come from the snapshot
/// they're looked up in, so this doesn't happen.
fn missing() -> LuaError {
    LuaError::runtime("plugin object refers to nothing")
}

// ── FileContext ─────────────────────────────────────────────────────────────────

/// The main object passed to a plugin's `run(ctx)` function.
pub(super) struct LuaFileContext {
    run: Arc<RunScope>,
}

impl LuaFileContext {
    pub(super) fn new(run: Arc<RunScope>) -> Self {
        LuaFileContext { run }
    }

    fn emit(&self, lua: &Lua, range: &LuaTable, message: &LuaString, severity: DiagnosticSeverity) -> LuaResult<()> {
        // A plugin's range table may have an `__index`.
        let (start, end): (usize, usize) = reenter(lua, || Ok((range.get("start")?, range.get("end")?)))?;
        let message = message.to_str()?;
        let mut cut = message.len().min(MAX_MESSAGE_BYTES);
        while !message.is_char_boundary(cut) {
            cut -= 1;
        }
        let message = message[..cut].to_string();
        self.run.with(|data| {
            if data.diags.len() >= MAX_DIAGNOSTICS {
                data.dropped += 1;
                return;
            }
            data.diags.push(PluginDiagnostic {
                code: data.plugin_code.clone(),
                message,
                severity,
                start,
                end,
            });
        })
    }
}

impl LuaUserData for LuaFileContext {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("uri", |_, this| this.run.with(|data| data.file_uri.clone()));
        fields.add_field_method_get("file_name", |_, this| this.run.with(|data| data.file_name.clone()));
    }

    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("find_locals", |lua, this, opts: LuaValue| {
            // `opts` may have an `__index`.
            let (name_filter, init_filter) = reenter(lua, || parse_find_opts(&opts))?;
            let snap = this.run.snap()?;
            let vars = query::find_locals(&snap, name_filter.as_deref(), init_filter.as_deref());
            build_unmetered(lua, || {
                let result = lua.create_table()?;
                for (i, sym_idx) in vars.into_iter().enumerate() {
                    result.raw_set(i + 1, lua.create_userdata(LuaVariable { run: this.run.clone(), sym_idx })?)?;
                }
                Ok(result)
            })
        });

        methods.add_method("find_event_declarations", |lua, this, type_name: Option<String>| {
            let snap = this.run.snap()?;
            let events = query::find_event_declarations(&snap, type_name.as_deref());
            build_unmetered(lua, || {
                let result = lua.create_table()?;
                for (i, ev) in events.into_iter().enumerate() {
                    let entry = lua.create_table()?;
                    entry.raw_set("type_name", ev.type_name)?;
                    entry.raw_set("event_name", ev.event_name)?;
                    if let Some((start, end)) = ev.range {
                        entry.raw_set("range", make_range_table(lua, start, end)?)?;
                    }
                    if let Some(uri) = ev.source_path.as_deref().and_then(abs_path_to_uri) {
                        entry.raw_set("source_uri", uri.to_string())?;
                    }
                    let params = lua.create_table()?;
                    for (j, p) in ev.params.into_iter().enumerate() {
                        let param = lua.create_table()?;
                        param.raw_set("name", p.name)?;
                        param.raw_set("type_name", p.type_name)?;
                        param.raw_set("nilable", p.nilable)?;
                        if let Some(d) = p.description {
                            param.raw_set("description", d)?;
                        }
                        params.raw_set(j + 1, param)?;
                    }
                    entry.raw_set("params", params)?;
                    result.raw_set(i + 1, entry)?;
                }
                Ok(result)
            })
        });

        methods.add_method("warn", |lua, this, (range, msg): (LuaTable, LuaString)| {
            this.emit(lua, &range, &msg, DiagnosticSeverity::WARNING)
        });

        methods.add_method("hint", |lua, this, (range, msg): (LuaTable, LuaString)| {
            this.emit(lua, &range, &msg, DiagnosticSeverity::HINT)
        });

        methods.add_method("error", |lua, this, (range, msg): (LuaTable, LuaString)| {
            this.emit(lua, &range, &msg, DiagnosticSeverity::ERROR)
        });

        methods.add_method("info", |lua, this, (range, msg): (LuaTable, LuaString)| {
            this.emit(lua, &range, &msg, DiagnosticSeverity::INFORMATION)
        });
    }
}

fn parse_find_opts(opts: &LuaValue) -> LuaResult<(Option<String>, Option<String>)> {
    match opts {
        LuaValue::Table(t) => {
            let name: Option<String> = t.get("name")?;
            let init: Option<String> = t.get("init")?;
            Ok((name, init))
        }
        LuaValue::Nil => Ok((None, None)),
        _ => Err(LuaError::runtime("find_locals expects a table or nil")),
    }
}

// ── Variable ────────────────────────────────────────────────────────────────────

struct LuaVariable {
    run: Arc<RunScope>,
    sym_idx: SymbolIndex,
}

impl LuaVariable {
    fn read<R>(&self, f: impl FnOnce(query::VariableInfo) -> R) -> LuaResult<R> {
        let snap = self.run.snap()?;
        query::variable(&snap, self.sym_idx).map(f).ok_or_else(missing)
    }
}

impl LuaUserData for LuaVariable {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("name", |_, this| this.read(|v| v.name.to_string()));
        fields.add_field_method_get("range", |lua, this| {
            let (start, end) = this.read(|v| (v.def_start, v.def_end))?;
            make_range_table(lua, start, end)
        });
        fields.add_field_method_get("init", |lua, this| {
            match this.read(|v| v.init_expr)? {
                Some(expr_id) => Ok(LuaValue::UserData(lua.create_userdata(LuaInitializer {
                    run: this.run.clone(),
                    expr_id,
                })?)),
                None => Ok(LuaNil),
            }
        });
    }

    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("field_reads", |lua, this, ()| {
            let reads = query::field_reads(&*this.run.snap()?, this.sym_idx);
            to_field_access_table(lua, &this.run, reads)
        });

        methods.add_method("field_writes", |lua, this, ()| {
            let writes = query::field_writes(&*this.run.snap()?, this.sym_idx);
            to_field_access_table(lua, &this.run, writes)
        });

        methods.add_method("method_calls", |lua, this, ()| {
            let calls = query::method_calls(&*this.run.snap()?, this.sym_idx);
            build_unmetered(lua, || {
                let result = lua.create_table()?;
                for (i, call) in calls.into_iter().enumerate() {
                    result.raw_set(i + 1, lua.create_userdata(LuaMethodCall { run: this.run.clone(), call })?)?;
                }
                Ok(result)
            })
        });

        methods.add_method("method_defs", |lua, this, ()| {
            let defs = query::method_defs(&*this.run.snap()?, this.sym_idx);
            build_unmetered(lua, || {
                let result = lua.create_table()?;
                for (i, assignment) in defs.into_iter().enumerate() {
                    result.raw_set(i + 1, lua.create_userdata(LuaMethodDef { run: this.run.clone(), assignment })?)?;
                }
                Ok(result)
            })
        });
    }
}

// ── Initializer ─────────────────────────────────────────────────────────────────

struct LuaInitializer {
    run: Arc<RunScope>,
    expr_id: ExprId,
}

impl LuaUserData for LuaInitializer {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("kind", |_, this| {
            Ok(query::init_kind(&*this.run.snap()?, this.expr_id))
        });
    }

    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("fields", |lua, this, ()| {
            let fields = query::table_fields(&*this.run.snap()?, this.expr_id);
            build_unmetered(lua, || {
                let result = lua.create_table()?;
                for (i, f) in fields.into_iter().enumerate() {
                    let entry = lua.create_table()?;
                    entry.raw_set("name", f.name)?;
                    entry.raw_set("range", make_range_table(lua, f.range_start, f.range_end)?)?;
                    entry.raw_set("value_kind", f.value_kind.as_str())?;
                    result.raw_set(i + 1, entry)?;
                }
                Ok(result)
            })
        });

        methods.add_method("receiver", |_, this, ()| {
            Ok(query::call_init_info(&*this.run.snap()?, this.expr_id)
                .and_then(|c| c.receiver))
        });

        methods.add_method("method", |_, this, ()| {
            Ok(query::call_init_info(&*this.run.snap()?, this.expr_id)
                .and_then(|c| c.method))
        });

        methods.add_method("args", |lua, this, ()| {
            let snap = this.run.snap()?;
            let Some(call_info) = query::call_init_info(&snap, this.expr_id) else {
                return lua.create_table();
            };
            to_arg_table(lua, query::args_info(&snap, &call_info.arg_exprs, &call_info.arg_ranges))
        });
    }
}

// ── FieldAccess ─────────────────────────────────────────────────────────────────

struct LuaFieldAccess {
    run: Arc<RunScope>,
    site: FieldAccessSite,
}

impl LuaFieldAccess {
    fn read<R>(&self, f: impl FnOnce(query::FieldAccessInfo) -> R) -> LuaResult<R> {
        let snap = self.run.snap()?;
        query::field_access(&snap, self.site).map(f).ok_or_else(missing)
    }
}

impl LuaUserData for LuaFieldAccess {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("field_name", |_, this| this.read(|a| a.field_name.to_string()));
        fields.add_field_method_get("range", |lua, this| {
            let (start, end) = this.read(|a| (a.range_start, a.range_end))?;
            make_range_table(lua, start, end)
        });
    }
}

// ── MethodCall ──────────────────────────────────────────────────────────────────

struct LuaMethodCall {
    run: Arc<RunScope>,
    call: ExprId,
}

impl LuaMethodCall {
    fn read<R>(&self, f: impl FnOnce(&AnalysisSnapshot, query::MethodCallInfo) -> R) -> LuaResult<R> {
        let snap = self.run.snap()?;
        let info = query::method_call(&snap, self.call).ok_or_else(missing)?;
        Ok(f(&snap, info))
    }
}

impl LuaUserData for LuaMethodCall {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("method_name", |_, this| this.read(|_, c| c.method_name.to_string()));
        fields.add_field_method_get("range", |lua, this| {
            let (start, end) = this.read(|_, c| (c.range_start, c.range_end))?;
            make_range_table(lua, start, end)
        });
    }

    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("args", |lua, this, ()| {
            let args = this.read(|snap, c| query::args_info(snap, c.arg_exprs, c.arg_ranges))?;
            to_arg_table(lua, args)
        });
    }
}

// ── MethodDef ───────────────────────────────────────────────────────────────────

struct LuaMethodDef {
    run: Arc<RunScope>,
    /// Index into the snapshot's `field_assignments`.
    assignment: usize,
}

impl LuaMethodDef {
    fn read<R>(&self, f: impl FnOnce(query::MethodDefInfo) -> R) -> LuaResult<R> {
        let snap = self.run.snap()?;
        query::method_def(&snap, self.assignment).map(f).ok_or_else(missing)
    }
}

impl LuaUserData for LuaMethodDef {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("method_name", |_, this| this.read(|d| d.method_name.to_string()));
        fields.add_field_method_get("range", |lua, this| {
            let (start, end) = this.read(|d| (d.range_start, d.range_end))?;
            make_range_table(lua, start, end)
        });
    }

    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("params", |lua, this, ()| {
            let func_idx = this.read(|d| d.func_idx)?;
            let params = query::function_params(&*this.run.snap()?, func_idx);
            build_unmetered(lua, || {
                let result = lua.create_table()?;
                for (i, position) in params.into_iter().enumerate() {
                    result.raw_set(i + 1, lua.create_userdata(LuaParam { run: this.run.clone(), func_idx, position })?)?;
                }
                Ok(result)
            })
        });
    }
}

// ── Param ───────────────────────────────────────────────────────────────────────

struct LuaParam {
    run: Arc<RunScope>,
    func_idx: FunctionIndex,
    /// Position in the function's parameter list.
    position: usize,
}

impl LuaParam {
    fn read<R>(&self, f: impl FnOnce(query::ParamInfo) -> R) -> LuaResult<R> {
        let snap = self.run.snap()?;
        query::function_param(&snap, self.func_idx, self.position).map(f).ok_or_else(missing)
    }
}

impl LuaUserData for LuaParam {
    fn add_fields<F: LuaUserDataFields<Self>>(fields: &mut F) {
        fields.add_field_method_get("name", |_, this| this.read(|p| p.name.to_string()));
        fields.add_field_method_get("index", |_, this| this.read(|p| p.param_index + 1)); // 1-based for Lua
        fields.add_field_method_get("type_name", |_, this| this.read(|p| p.type_name));
        fields.add_field_method_get("nilable", |_, this| this.read(|p| p.nilable));
    }

    fn add_methods<M: LuaUserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("comparisons", |lua, this, ()| {
            let sym_idx = this.read(|p| p.sym_idx)?;
            let comps = query::symbol_comparisons(&*this.run.snap()?, sym_idx);
            build_unmetered(lua, || {
                let result = lua.create_table()?;
                for (i, c) in comps.into_iter().enumerate() {
                    let entry = lua.create_table()?;
                    entry.raw_set("range", make_range_table(lua, c.range_start, c.range_end)?)?;
                    set_literal(&entry, c.literal)?;
                    result.raw_set(i + 1, entry)?;
                }
                Ok(result)
            })
        });
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────────────

fn make_range_table(lua: &Lua, start: u32, end: u32) -> LuaResult<LuaTable> {
    let t = lua.create_table()?;
    t.raw_set("start", start as usize)?;
    t.raw_set("end", end as usize)?;
    Ok(t)
}

fn to_field_access_table(lua: &Lua, run: &Arc<RunScope>, sites: Vec<FieldAccessSite>) -> LuaResult<LuaTable> {
    build_unmetered(lua, || {
        let result = lua.create_table()?;
        for (i, site) in sites.into_iter().enumerate() {
            result.raw_set(i + 1, lua.create_userdata(LuaFieldAccess { run: run.clone(), site })?)?;
        }
        Ok(result)
    })
}

fn to_arg_table(lua: &Lua, args: Vec<query::ArgInfo>) -> LuaResult<LuaTable> {
    build_unmetered(lua, || {
        let result = lua.create_table()?;
        for (i, a) in args.into_iter().enumerate() {
            let entry = lua.create_table()?;
            entry.raw_set("range", make_range_table(lua, a.range_start, a.range_end)?)?;
            entry.raw_set("kind", a.kind)?;
            set_literal(&entry, a.literal)?;
            result.raw_set(i + 1, entry)?;
        }
        Ok(result)
    })
}

fn set_literal(entry: &LuaTable, literal: Option<LiteralValue>) -> LuaResult<()> {
    match literal {
        Some(LiteralValue::String(s)) => entry.raw_set("literal", s),
        Some(LiteralValue::Number(n)) => entry.raw_set("literal", n),
        Some(LiteralValue::Boolean(b)) => entry.raw_set("literal", b),
        Some(LiteralValue::Nil) | None => Ok(()),
    }
}
