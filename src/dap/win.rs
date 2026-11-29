//! Native Windows x64 debugger behind `runxc dap`.
//!
//! - Process control: `CreateProcessW(DEBUG_ONLY_THIS_PROCESS | CREATE_NO_WINDOW)`,
//!   `WaitForDebugEvent` / `ContinueDebugEvent`, software breakpoints (`int3`) and
//!   the trap flag for single steps. Program output is read from pipes, so no
//!   console window ever appears.
//! - Symbols: the program's PDB (written by `link.exe /DEBUG` from runxc's CodeView)
//!   is read with the system `dbghelp.dll`: functions, the line table and the
//!   frame-pointer relative locals (`S_REGREL32`) and globals (`S_GDATA32`).
//! - Stack: runX debug builds keep frame pointers, so frames are walked through the
//!   RBP chain (`[rbp]` = caller's rbp, `[rbp + 8]` = return address).
//!
//! Stepping works on source lines: `next` puts temporary breakpoints on every other
//! line of the current function and on the return address (a hit only counts in the
//! same frame — recursion is handled by comparing frame pointers); `stepIn`
//! single-steps, entering runX functions after their prologue and running through
//! functions without line information (runtime, kernel32); `stepOut` breaks on the
//! return address.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use serde_json::{Value, json};
use windows_sys::Win32::Foundation::{
    CloseHandle, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, EXCEPTION_BREAKPOINT,
    EXCEPTION_SINGLE_STEP, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::ReadFile;
use windows_sys::Win32::System::Diagnostics::Debug::*;
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DEBUG_ONLY_THIS_PROCESS,
    PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOW, TerminateProcess,
};

use super::eval::{self, Val};
use super::{Out, build_for_debug};

enum Msg {
    Req(Value),
    Output(&'static str, String),
    InputClosed,
}

/// `RUNX_DAP_TRACE=1`: log engine internals to stderr.
fn trace(msg: &str) {
    if std::env::var_os("RUNX_DAP_TRACE").is_some_and(|v| v != "0") {
        eprintln!("[runxc dap] {msg}");
    }
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let mut n = 0;
    unsafe {
        while *p.add(n) != 0 {
            n += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
    }
}

/// Paths are compared case-insensitively with `\` separators (Windows rules).
fn norm(p: &str) -> String {
    p.replace('/', "\\").to_lowercase()
}

/// What a variable holds, from its PDB type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Int,
    Bool,
    Str,
    /// A pointer to an array header `{ len, cap, data }` (element kind).
    Array(ElemKind),
    /// A pointer to a struct (PDB type index of the structure).
    Struct(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ElemKind {
    Int,
    Bool,
    Str,
}

#[derive(Clone, Debug)]
struct Row {
    addr: u64,
    line: u32,
    file: String,
}

#[derive(Clone, Debug)]
struct Func {
    name: String,
    start: u64,
    size: u64,
}

#[derive(Clone, Debug)]
struct Frame {
    pc: u64,
    rbp: u64,
    func: String,
    file: String,
    line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Continue,
    Next,
    StepIn,
    StepOut,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sub {
    /// Single-stepping (stepIn).
    Stepping,
    /// Entered a runX function: run to the temporary breakpoint after its prologue.
    Arrive,
    /// Inside code without line information: run to `ret` and resume stepping
    /// once the stack pointer is above `rsp`.
    SkipOut { ret: u64, rsp: u64 },
}

#[derive(Clone, Debug)]
struct Step {
    mode: Mode,
    sub: Sub,
    rbp: u64,
    row: u64,
    /// Source line where the step started.
    line: u32,
    ret: Option<u64>,
    count: u32,
}

#[derive(Clone, Debug)]
struct UserBp {
    id: i64,
    file: String,
    addrs: Vec<u64>,
}

/// The event waiting for `ContinueDebugEvent`.
#[derive(Clone, Copy)]
struct Held {
    pid: u32,
    tid: u32,
    status: i32,
}

struct Engine {
    hp: HANDLE,
    main_tid: u32,
    threads: HashMap<u32, HANDLE>,
    base: u64,
    rows: Vec<Row>,
    funcs: Vec<Func>,
    globals: Vec<(String, u64, Kind)>,
    installed: HashMap<u64, u8>,
    user: Vec<UserBp>,
    temps: HashSet<u64>,
    step: Option<Step>,
    reinsert: Option<u64>,
    held: Option<Held>,
    running: bool,
    loader_seen: bool,
    configured: bool,
    stop_on_entry: bool,
    frames: Vec<Frame>,
    exit_code: Option<u32>,
}

// ───────────── dbghelp ─────────────

struct SymRec {
    name: String,
    flags: u32,
    register: u32,
    address: u64,
    type_index: u32,
    tag: u32,
    size: u32,
}

unsafe extern "system" fn collect_syms(
    info: *const SYMBOL_INFOW,
    _size: u32,
    ctx: *const c_void,
) -> i32 {
    unsafe {
        let v = &mut *(ctx as *mut Vec<SymRec>);
        let s = &*info;
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(
            s.Name.as_ptr(),
            s.NameLen as usize,
        ))
        .trim_end_matches('\0')
        .to_string();
        v.push(SymRec {
            name,
            flags: s.Flags,
            register: s.Register,
            address: s.Address,
            type_index: s.TypeIndex,
            tag: s.Tag,
            size: s.Size,
        });
    }
    1
}

unsafe extern "system" fn collect_lines(info: *const SRCCODEINFOW, ctx: *const c_void) -> i32 {
    unsafe {
        let v = &mut *(ctx as *mut Vec<Row>);
        let s = &*info;
        v.push(Row {
            addr: s.Address,
            line: s.LineNumber,
            file: from_wide(s.FileName.as_ptr()),
        });
    }
    1
}

const SYMTAG_FUNCTION: u32 = 5;
const SYMTAG_DATA: u32 = 7;
const SYMFLAG_REGREL_FLAG: u32 = 0x10;

impl Engine {
    fn thread(&self, tid: u32) -> HANDLE {
        *self
            .threads
            .get(&tid)
            .unwrap_or(&self.threads[&self.main_tid])
    }

    fn get_ctx(&self, tid: u32) -> Box<CONTEXT> {
        let mut c: Box<CONTEXT> = Box::new(unsafe { std::mem::zeroed() });
        c.ContextFlags = CONTEXT_FULL_AMD64;
        let ok = unsafe { GetThreadContext(self.thread(tid), &mut *c) };
        trace(&format!(
            "GetThreadContext tid {tid} ok={ok} rip={:#x}",
            c.Rip
        ));
        c
    }

    fn set_ctx(&self, tid: u32, c: &CONTEXT) {
        let ok = unsafe { SetThreadContext(self.thread(tid), c) };
        trace(&format!(
            "SetThreadContext tid {tid} ok={ok} rip={:#x}",
            c.Rip
        ));
    }

    fn read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let mut n = 0usize;
        unsafe {
            ReadProcessMemory(
                self.hp,
                addr as *const c_void,
                buf.as_mut_ptr() as *mut c_void,
                buf.len(),
                &mut n,
            ) != 0
                && n == buf.len()
        }
    }

    fn read_u64(&self, addr: u64) -> Option<u64> {
        let mut b = [0u8; 8];
        self.read(addr, &mut b).then(|| u64::from_le_bytes(b))
    }

    fn write_byte(&self, addr: u64, b: u8) -> bool {
        let mut n = 0usize;
        unsafe {
            let ok = WriteProcessMemory(
                self.hp,
                addr as *const c_void,
                &b as *const u8 as *const c_void,
                1,
                &mut n,
            ) != 0;
            FlushInstructionCache(self.hp, addr as *const c_void, 1);
            ok
        }
    }

    fn install(&mut self, addr: u64) {
        if self.installed.contains_key(&addr) {
            return;
        }
        let mut b = [0u8; 1];
        if self.read(addr, &mut b) && self.write_byte(addr, 0xCC) {
            trace(&format!("install {addr:#x} (was {:#04x})", b[0]));
            self.installed.insert(addr, b[0]);
        }
    }

    fn uninstall(&mut self, addr: u64) {
        if let Some(orig) = self.installed.remove(&addr) {
            let ok = self.write_byte(addr, orig);
            let mut now = [0u8; 8];
            self.read(addr, &mut now);
            trace(&format!(
                "uninstall {addr:#x} -> {orig:#04x} ok={ok} now {now:02x?}"
            ));
        }
    }

    fn wanted(&self) -> HashSet<u64> {
        let mut w: HashSet<u64> = self.user.iter().flat_map(|b| b.addrs.clone()).collect();
        w.extend(self.temps.iter().copied());
        w
    }

    /// Make memory match the wanted breakpoints, except `skip` (being stepped over).
    fn sync(&mut self, skip: Option<u64>) {
        let w = self.wanted();
        let have: Vec<u64> = self.installed.keys().copied().collect();
        for a in have {
            if !w.contains(&a) || Some(a) == skip {
                self.uninstall(a);
            }
        }
        for a in w {
            if Some(a) != skip {
                self.install(a);
            }
        }
    }

    fn load_symbols(&mut self, file: HANDLE, exe: &Path) -> Result<(), String> {
        unsafe {
            SymSetOptions(SYMOPT_LOAD_LINES | SYMOPT_UNDNAME | SYMOPT_FAIL_CRITICAL_ERRORS);
            let dir = wide(exe.parent().unwrap_or(Path::new(".")).as_os_str());
            if SymInitializeW(self.hp, dir.as_ptr(), 0) == 0 {
                return Err("dbghelp: SymInitialize failed".into());
            }
            let path = wide(exe.as_os_str());
            let base = SymLoadModuleExW(
                self.hp,
                file,
                path.as_ptr(),
                std::ptr::null(),
                self.base,
                0,
                std::ptr::null(),
                0,
            );
            if base == 0 {
                return Err(format!(
                    "dbghelp could not load the symbols of {}",
                    exe.display()
                ));
            }
            let mut rows: Vec<Row> = Vec::new();
            SymEnumLinesW(
                self.hp,
                self.base,
                std::ptr::null(),
                std::ptr::null(),
                Some(collect_lines),
                &mut rows as *mut _ as *const c_void,
            );
            rows.sort_by_key(|r| r.addr);
            rows.dedup_by_key(|r| r.addr);
            self.rows = rows;
            let mut syms: Vec<SymRec> = Vec::new();
            let star = wide(std::ffi::OsStr::new("*"));
            SymEnumSymbolsW(
                self.hp,
                self.base,
                star.as_ptr(),
                Some(collect_syms),
                &mut syms as *mut _ as *const c_void,
            );
            for s in syms {
                if s.tag == SYMTAG_FUNCTION {
                    self.funcs.push(Func {
                        name: s.name,
                        start: s.address,
                        size: s.size as u64,
                    });
                } else if s.tag == SYMTAG_DATA && s.flags & SYMFLAG_REGREL_FLAG == 0 {
                    let kind = self.kind_of(s.type_index);
                    self.globals.push((s.name, s.address, kind));
                }
            }
            self.funcs.sort_by_key(|f| f.start);
        }
        if self.rows.is_empty() {
            return Err(
                "the program has no line information (was it built with the debug profile?)".into(),
            );
        }
        Ok(())
    }

    fn type_len(&self, ti: u32) -> u64 {
        let mut len: u64 = 0;
        unsafe {
            SymGetTypeInfo(
                self.hp,
                self.base,
                ti,
                TI_GET_LENGTH,
                &mut len as *mut u64 as *mut c_void,
            );
        }
        len
    }

    fn type_info_u32(&self, ti: u32, what: IMAGEHLP_SYMBOL_TYPE_INFO) -> u32 {
        let mut v: u32 = 0;
        unsafe {
            SymGetTypeInfo(
                self.hp,
                self.base,
                ti,
                what,
                &mut v as *mut u32 as *mut c_void,
            );
        }
        v
    }

    fn type_name(&self, ti: u32) -> String {
        let mut p: *mut u16 = std::ptr::null_mut();
        unsafe {
            if SymGetTypeInfo(
                self.hp,
                self.base,
                ti,
                TI_GET_SYMNAME,
                &mut p as *mut *mut u16 as *mut c_void,
            ) == 0
                || p.is_null()
            {
                return String::new();
            }
            let s = from_wide(p);
            windows_sys::Win32::Foundation::LocalFree(p as *mut c_void);
            s
        }
    }

    /// The runX kind of a PDB type: by size, and pointers to `int[]` / `bool[]` /
    /// `string[]` headers are arrays.
    fn kind_of(&self, ti: u32) -> Kind {
        const SYMTAG_POINTER: u32 = 14;
        if self.type_info_u32(ti, TI_GET_SYMTAG) == SYMTAG_POINTER {
            let pointee = self.type_info_u32(ti, TI_GET_TYPEID);
            match self.type_name(pointee).as_str() {
                "int[]" => return Kind::Array(ElemKind::Int),
                "bool[]" => return Kind::Array(ElemKind::Bool),
                "string[]" => return Kind::Array(ElemKind::Str),
                "" => {}
                _ => return Kind::Struct(pointee),
            }
        }
        match self.type_len(ti) {
            1 => Kind::Bool,
            16 => Kind::Str,
            _ => Kind::Int,
        }
    }

    fn func_at(&self, addr: u64) -> Option<&Func> {
        let i = self.funcs.partition_point(|f| f.start <= addr);
        let f = self.funcs.get(i.checked_sub(1)?)?;
        (addr < f.start + f.size.max(1)).then_some(f)
    }

    /// The line-table row containing `addr` (only inside functions with lines).
    fn row_at(&self, addr: u64) -> Option<&Row> {
        let f = self.func_at(addr)?;
        let i = self.rows.partition_point(|r| r.addr <= addr);
        let r = self.rows.get(i.checked_sub(1)?)?;
        (r.addr >= f.start).then_some(r)
    }

    fn rows_of(&self, f: &Func) -> Vec<Row> {
        self.rows
            .iter()
            .filter(|r| r.addr >= f.start && r.addr < f.start + f.size)
            .cloned()
            .collect()
    }

    fn has_lines(&self, addr: u64) -> bool {
        self.row_at(addr).is_some()
    }

    /// First row after the prologue of the function starting at `start`.
    fn after_prologue(&self, start: u64) -> Option<u64> {
        let f = self.func_at(start)?.clone();
        let rows = self.rows_of(&f);
        rows.iter().find(|r| r.addr > f.start).map(|r| r.addr)
    }

    /// Addresses for a breakpoint on `line` of `file`: every row of the first line
    /// at or after `line` that has code (prologue rows move past the prologue).
    fn resolve(&self, file: &str, line: u32) -> Option<(u32, Vec<u64>)> {
        let f = norm(file);
        let mut lines: BTreeMap<u32, Vec<u64>> = BTreeMap::new();
        for r in &self.rows {
            if norm(&r.file) == f && r.line >= line {
                lines.entry(r.line).or_default().push(r.addr);
            }
        }
        let (l, addrs) = lines.into_iter().next()?;
        if l > line + 20 {
            return None;
        }
        let addrs = addrs
            .into_iter()
            .filter_map(|a| match self.func_at(a) {
                Some(func) if func.start == a => self.after_prologue(a),
                Some(_) => Some(a),
                None => None,
            })
            .collect::<HashSet<u64>>()
            .into_iter()
            .collect();
        Some((l, addrs))
    }

    fn walk(&self, tid: u32) -> Vec<Frame> {
        let c = self.get_ctx(tid);
        let (mut pc, mut rbp, rsp) = (c.Rip, c.Rbp, c.Rsp);
        let mut out = Vec::new();
        // Stopped at a function's first instruction: its frame is not set up yet.
        if let Some(f) = self.func_at(pc)
            && f.start == pc
            && let Some(ret) = self.read_u64(rsp)
        {
            if let Some(r) = self.row_at(pc) {
                out.push(Frame {
                    pc,
                    rbp,
                    func: f.name.clone(),
                    file: r.file.clone(),
                    line: r.line,
                });
            }
            pc = ret;
        }
        let mut first = out.is_empty();
        while out.len() < 10_000 {
            let lookup = if first { pc } else { pc.wrapping_sub(1) };
            let (Some(f), Some(r)) = (self.func_at(lookup), self.row_at(lookup)) else {
                break;
            };
            out.push(Frame {
                pc,
                rbp,
                func: f.name.clone(),
                file: r.file.clone(),
                line: r.line,
            });
            first = false;
            let (Some(next_rbp), Some(ret)) = (self.read_u64(rbp), self.read_u64(rbp + 8)) else {
                break;
            };
            if next_rbp <= rbp && next_rbp != 0 {
                // A frame-pointer chain only grows towards higher addresses.
                break;
            }
            pc = ret;
            rbp = next_rbp;
        }
        out
    }

    /// Fields of a struct type: (name, byte offset, kind).
    fn struct_fields(&self, ti: u32) -> Vec<(String, u64, Kind)> {
        let n = self.type_info_u32(ti, TI_GET_CHILDRENCOUNT) as usize;
        if n == 0 || n > 4096 {
            return Vec::new();
        }
        // TI_FINDCHILDREN_PARAMS: Count, Start, then Count child ids.
        let mut buf = vec![0u32; 2 + n];
        buf[0] = n as u32;
        unsafe {
            SymGetTypeInfo(
                self.hp,
                self.base,
                ti,
                TI_FINDCHILDREN,
                buf.as_mut_ptr() as *mut c_void,
            );
        }
        buf[2..]
            .iter()
            .map(|&child| {
                let off = self.type_info_u32(child, TI_GET_OFFSET) as u64;
                let fty = self.type_info_u32(child, TI_GET_TYPEID);
                (self.type_name(child), off, self.kind_of(fty))
            })
            .collect()
    }

    fn read_value(&self, addr: u64, kind: Kind) -> Val {
        self.read_value_depth(addr, kind, 0)
    }

    fn read_value_depth(&self, addr: u64, kind: Kind, depth: u32) -> Val {
        match kind {
            Kind::Struct(ti) => {
                let p = self.read_u64(addr).unwrap_or(0);
                let name = self.type_name(ti);
                if p == 0 || depth > 4 {
                    return Val::Struct(name, Vec::new());
                }
                let fields = self
                    .struct_fields(ti)
                    .into_iter()
                    .map(|(n, off, k)| (n, self.read_value_depth(p + off, k, depth + 1)))
                    .collect();
                Val::Struct(name, fields)
            }
            Kind::Array(e) => {
                let hdr = self.read_u64(addr).unwrap_or(0);
                if hdr == 0 {
                    return Val::Array("array", Vec::new());
                }
                let len = self.read_u64(hdr).unwrap_or(0).min(10_000);
                let data = self.read_u64(hdr + 16).unwrap_or(0);
                let (stride, ek, name) = match e {
                    ElemKind::Int => (8, Kind::Int, "int[]"),
                    ElemKind::Bool => (8, Kind::Bool, "bool[]"),
                    ElemKind::Str => (16, Kind::Str, "string[]"),
                };
                let items = (0..len)
                    .map(|i| self.read_value(data + i * stride, ek))
                    .collect();
                Val::Array(name, items)
            }
            Kind::Bool => {
                let mut b = [0u8; 1];
                self.read(addr, &mut b);
                Val::Bool(b[0] != 0)
            }
            Kind::Str => {
                let ptr = self.read_u64(addr).unwrap_or(0);
                let n = self.read_u64(addr + 8).unwrap_or(0).min(1 << 20) as usize;
                let mut buf = vec![0u8; n];
                if n > 0 && !self.read(ptr, &mut buf) {
                    return Val::Str("<unreadable>".into());
                }
                Val::Str(String::from_utf8_lossy(&buf).to_string())
            }
            _ => Val::Int(self.read_u64(addr).unwrap_or(0) as i64),
        }
    }

    fn locals(&self, frame_index: usize) -> Vec<(String, Val)> {
        let Some(fr) = self.frames.get(frame_index) else {
            return Vec::new();
        };
        let pc = if frame_index == 0 { fr.pc } else { fr.pc - 1 };
        let mut syms: Vec<SymRec> = Vec::new();
        unsafe {
            let mut sf: IMAGEHLP_STACK_FRAME = std::mem::zeroed();
            sf.InstructionOffset = pc;
            SymSetContext(self.hp, &sf, std::ptr::null());
            let star = wide(std::ffi::OsStr::new("*"));
            SymEnumSymbolsW(
                self.hp,
                0,
                star.as_ptr(),
                Some(collect_syms),
                &mut syms as *mut _ as *const c_void,
            );
        }
        syms.into_iter()
            .filter(|s| s.flags & SYMFLAG_REGREL_FLAG != 0 && s.register == 334)
            .map(|s| {
                let addr = fr.rbp.wrapping_add(s.address as i64 as u64);
                (s.name, self.read_value(addr, self.kind_of(s.type_index)))
            })
            .collect()
    }

    fn global_values(&self) -> Vec<(String, Val)> {
        self.globals
            .iter()
            .map(|(n, a, kind)| (n.clone(), self.read_value(*a, *kind)))
            .collect()
    }
}

// ───────────── session ─────────────

struct Session {
    out: Out,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    eng: Option<Engine>,
    pending_bps: Vec<Value>,
    next_bp_id: i64,
    done: bool,
}

fn pipe_reader(h: HANDLE, category: &'static str, tx: Sender<Msg>) {
    let h = h as usize;
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        let mut pending: Vec<u8> = Vec::new();
        loop {
            let mut n = 0u32;
            let ok = unsafe {
                ReadFile(
                    h as HANDLE,
                    buf.as_mut_ptr(),
                    buf.len() as u32,
                    &mut n,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || n == 0 {
                break;
            }
            trace(&format!("{category} read {:02x?}", &buf[..n as usize]));
            pending.extend_from_slice(&buf[..n as usize]);
            // Only send complete UTF-8 sequences.
            let valid = match std::str::from_utf8(&pending) {
                Ok(_) => pending.len(),
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                Err(_) => pending.len(),
            };
            let text = String::from_utf8_lossy(&pending[..valid]).to_string();
            pending.drain(..valid);
            if !text.is_empty() && tx.send(Msg::Output(category, text)).is_err() {
                break;
            }
        }
        if !pending.is_empty() {
            let _ = tx.send(Msg::Output(
                category,
                String::from_utf8_lossy(&pending).to_string(),
            ));
        }
        unsafe { CloseHandle(h as HANDLE) };
    });
}

fn inheritable_pipe() -> Result<(HANDLE, HANDLE), String> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    let (mut r, mut w): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
    if unsafe { CreatePipe(&mut r, &mut w, &sa, 0) } == 0 {
        return Err("CreatePipe failed".into());
    }
    Ok((r, w))
}

impl Session {
    fn launch(&mut self, req: &Value) -> Result<(), String> {
        let args = &req["arguments"];
        let built = build_for_debug(args, &self.out)?;
        let (out_r, out_w) = inheritable_pipe()?;
        let (err_r, err_w) = inheritable_pipe()?;
        let (in_r, in_w) = inheritable_pipe()?;
        unsafe {
            SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(err_r, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(in_w, HANDLE_FLAG_INHERIT, 0);
            CloseHandle(in_w); // the program reads end-of-file from stdin
        }
        let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdInput = in_r;
        si.hStdOutput = out_w;
        si.hStdError = err_w;
        let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let mut cmdline = wide(std::ffi::OsStr::new(&format!(
            "\"{}\"",
            built.exe.display()
        )));
        let app = wide(built.exe.as_os_str());
        let cwd = wide(built.cwd.as_os_str());
        let ok = unsafe {
            CreateProcessW(
                app.as_ptr(),
                cmdline.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                DEBUG_ONLY_THIS_PROCESS | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                std::ptr::null(),
                cwd.as_ptr(),
                &si,
                &mut pi,
            )
        };
        unsafe {
            CloseHandle(out_w);
            CloseHandle(err_w);
            CloseHandle(in_r);
        }
        if ok == 0 {
            return Err(format!(
                "cannot start {}: {}",
                built.exe.display(),
                std::io::Error::last_os_error()
            ));
        }
        pipe_reader(out_r, "stdout", self.tx.clone());
        pipe_reader(err_r, "stderr", self.tx.clone());
        let mut eng = Engine {
            hp: pi.hProcess,
            main_tid: pi.dwThreadId,
            threads: HashMap::from([(pi.dwThreadId, pi.hThread)]),
            base: 0,
            rows: Vec::new(),
            funcs: Vec::new(),
            globals: Vec::new(),
            installed: HashMap::new(),
            user: Vec::new(),
            temps: HashSet::new(),
            step: None,
            reinsert: None,
            held: None,
            running: true,
            loader_seen: false,
            configured: false,
            stop_on_entry: args["stopOnEntry"].as_bool().unwrap_or(false),
            frames: Vec::new(),
            exit_code: None,
        };
        // Run to the loader breakpoint: the process exists, nothing of it ran yet.
        let mut symbols: Result<(), String> = Ok(());
        while !eng.loader_seen {
            let mut ev: DEBUG_EVENT = unsafe { std::mem::zeroed() };
            if unsafe { WaitForDebugEvent(&mut ev, 10_000) } == 0 {
                unsafe { TerminateProcess(eng.hp, 1) };
                return Err("the program did not start (no debug event in 10 s)".into());
            }
            let mut status = DBG_CONTINUE;
            match ev.dwDebugEventCode {
                CREATE_PROCESS_DEBUG_EVENT => {
                    let info = unsafe { ev.u.CreateProcessInfo };
                    eng.base = info.lpBaseOfImage as u64;
                    symbols = eng.load_symbols(info.hFile, &built.exe);
                    if !info.hFile.is_null() {
                        unsafe { CloseHandle(info.hFile) };
                    }
                }
                LOAD_DLL_DEBUG_EVENT => {
                    let info = unsafe { ev.u.LoadDll };
                    if !info.hFile.is_null() {
                        unsafe { CloseHandle(info.hFile) };
                    }
                }
                CREATE_THREAD_DEBUG_EVENT => {
                    let info = unsafe { ev.u.CreateThread };
                    eng.threads.insert(ev.dwThreadId, info.hThread);
                }
                EXCEPTION_DEBUG_EVENT => {
                    let rec = unsafe { ev.u.Exception.ExceptionRecord };
                    if rec.ExceptionCode == EXCEPTION_BREAKPOINT {
                        eng.loader_seen = true;
                        eng.running = false;
                        eng.held = Some(Held {
                            pid: ev.dwProcessId,
                            tid: ev.dwThreadId,
                            status: DBG_CONTINUE,
                        });
                        continue;
                    }
                    status = DBG_EXCEPTION_NOT_HANDLED;
                }
                EXIT_PROCESS_DEBUG_EVENT => {
                    return Err("the program exited before it started".into());
                }
                _ => {}
            }
            unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, status) };
        }
        if let Err(e) = symbols {
            unsafe { TerminateProcess(eng.hp, 1) };
            return Err(e);
        }
        self.out.output(
            "console",
            &format!(
                "runxc: debugging {} (pid {}), {} functions, {} line rows\n",
                built.exe.display(),
                pi.dwProcessId,
                eng.funcs.len(),
                eng.rows.len()
            ),
        );
        self.eng = Some(eng);
        Ok(())
    }

    fn set_breakpoints(&mut self, req: &Value) {
        let args = &req["arguments"];
        let path = args["source"]["path"].as_str().unwrap_or("").to_string();
        let lines: Vec<u32> = match args["breakpoints"].as_array() {
            Some(a) => a
                .iter()
                .filter_map(|b| b["line"].as_u64())
                .map(|l| l as u32)
                .collect(),
            None => args["lines"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|l| l.as_u64())
                        .map(|l| l as u32)
                        .collect()
                })
                .unwrap_or_default(),
        };
        let Some(eng) = self.eng.as_mut() else {
            // Before launch: remember and answer as not yet verified.
            self.pending_bps.push(req.clone());
            let bps: Vec<Value> = lines
                .iter()
                .map(|l| json!({ "verified": false, "line": l, "message": "the program is not running yet" }))
                .collect();
            self.out.respond(req, json!({ "breakpoints": bps }));
            return;
        };
        let key = norm(&path);
        eng.user.retain(|b| norm(&b.file) != key);
        let mut result = Vec::new();
        for line in lines {
            self.next_bp_id += 1;
            let id = self.next_bp_id;
            match eng.resolve(&path, line) {
                Some((actual, addrs)) if !addrs.is_empty() => {
                    eng.user.push(UserBp {
                        id,
                        file: path.clone(),
                        addrs,
                    });
                    result.push(json!({
                        "id": id, "verified": true, "line": actual,
                        "source": { "path": path },
                    }));
                }
                _ => result.push(json!({
                    "id": id, "verified": false, "line": line,
                    "message": "no code on or after this line",
                })),
            }
        }
        if !eng.running {
            eng.sync(eng.reinsert);
        }
        self.out.respond(req, json!({ "breakpoints": result }));
    }

    /// Resume the held event in `mode`.
    fn resume(&mut self, mode: Mode) {
        let Some(eng) = self.eng.as_mut() else { return };
        let Some(held) = eng.held.take() else { return };
        let mut c = eng.get_ctx(held.tid);
        let rip = c.Rip;
        let mut step = Step {
            mode,
            sub: Sub::Stepping,
            rbp: c.Rbp,
            row: eng.row_at(rip).map(|r| r.addr).unwrap_or(0),
            line: eng.row_at(rip).map(|r| r.line).unwrap_or(0),
            ret: None,
            count: 0,
        };
        eng.temps.clear();
        let ret = eng
            .read_u64(c.Rbp + 8)
            .filter(|r| eng.has_lines(r.wrapping_sub(1)));
        match mode {
            Mode::Continue => {}
            Mode::Next => {
                if let Some(f) = eng.func_at(rip).cloned() {
                    for r in eng.rows_of(&f) {
                        // Other lines only (a step ends on a different line).
                        if r.line != step.line && r.addr != f.start {
                            eng.temps.insert(r.addr);
                        }
                    }
                }
                if let Some(r) = ret {
                    eng.temps.insert(r);
                }
                step.ret = ret;
            }
            Mode::StepOut => {
                if let Some(r) = ret {
                    eng.temps.insert(r);
                }
                step.ret = ret;
            }
            Mode::StepIn => {}
        }
        if mode == Mode::Continue && eng.temps.is_empty() {
            eng.step = None;
        } else {
            eng.step = Some(step);
        }
        let over = eng.wanted().contains(&rip).then_some(rip);
        eng.reinsert = over;
        eng.sync(over);
        if over.is_some() || mode == Mode::StepIn {
            c.EFlags |= 0x100; // trap flag
            eng.set_ctx(held.tid, &c);
        }
        eng.frames.clear();
        eng.running = true;
        unsafe { ContinueDebugEvent(held.pid, held.tid, held.status) };
    }

    fn stop(&mut self, reason: &str, tid: u32, extra: Value) {
        let Some(eng) = self.eng.as_mut() else { return };
        eng.temps.clear();
        eng.step = None;
        eng.running = false;
        let skip = eng.get_ctx(tid).Rip;
        eng.sync(Some(skip));
        eng.reinsert = None;
        eng.frames = eng.walk(tid);
        let mut body = json!({
            "reason": reason,
            "threadId": eng.main_tid,
            "allThreadsStopped": true,
        });
        if let (Value::Object(b), Value::Object(e)) = (&mut body, extra) {
            b.extend(e);
        }
        self.out.event("stopped", body);
    }

    /// Handle one debug event while running.
    fn on_event(&mut self, ev: &DEBUG_EVENT) {
        let eng = self.eng.as_mut().expect("engine");
        let (pid, tid) = (ev.dwProcessId, ev.dwThreadId);
        let cont = |status: i32| unsafe {
            ContinueDebugEvent(pid, tid, status);
        };
        match ev.dwDebugEventCode {
            CREATE_THREAD_DEBUG_EVENT => {
                let info = unsafe { ev.u.CreateThread };
                eng.threads.insert(tid, info.hThread);
                cont(DBG_CONTINUE);
            }
            EXIT_THREAD_DEBUG_EVENT => {
                if tid != eng.main_tid {
                    eng.threads.remove(&tid);
                }
                cont(DBG_CONTINUE);
            }
            LOAD_DLL_DEBUG_EVENT => {
                let info = unsafe { ev.u.LoadDll };
                if !info.hFile.is_null() {
                    unsafe { CloseHandle(info.hFile) };
                }
                cont(DBG_CONTINUE);
            }
            EXIT_PROCESS_DEBUG_EVENT => {
                let code = unsafe { ev.u.ExitProcess.dwExitCode };
                eng.exit_code = Some(code);
                eng.running = false;
                cont(DBG_CONTINUE);
                unsafe { SymCleanup(eng.hp) };
                self.finish(code);
            }
            EXCEPTION_DEBUG_EVENT => {
                let rec = unsafe { ev.u.Exception.ExceptionRecord };
                let first = unsafe { ev.u.Exception.dwFirstChance } != 0;
                let addr = rec.ExceptionAddress as u64;
                let held = Held {
                    pid,
                    tid,
                    status: DBG_CONTINUE,
                };
                match rec.ExceptionCode {
                    EXCEPTION_BREAKPOINT if eng.installed.contains_key(&addr) => {
                        let mut c = eng.get_ctx(tid);
                        c.Rip = addr;
                        eng.set_ctx(tid, &c);
                        eng.uninstall(addr);
                        eng.held = Some(held);
                        self.on_breakpoint(tid, addr, c.Rsp, c.Rbp);
                    }
                    EXCEPTION_BREAKPOINT => {
                        // `pause` (DebugBreakProcess) or a breakpoint we did not set.
                        eng.held = Some(held);
                        self.stop("pause", tid, json!({}));
                    }
                    EXCEPTION_SINGLE_STEP => {
                        eng.held = Some(held);
                        self.on_single_step(tid);
                    }
                    code => {
                        let what = match code as u32 {
                            0xC0000005 => "access violation",
                            0xC00000FD => "stack overflow",
                            0xC0000094 => "integer division by zero",
                            0xC0000095 => "integer overflow",
                            _ => "exception",
                        };
                        eng.held = Some(Held {
                            status: DBG_EXCEPTION_NOT_HANDLED,
                            ..held
                        });
                        let text = format!(
                            "{what} (0x{:08X}){}",
                            code as u32,
                            if first {
                                ""
                            } else {
                                ", not handled: the program ends"
                            }
                        );
                        self.out.output("stderr", &format!("runxc: {text}\n"));
                        self.stop(
                            "exception",
                            tid,
                            json!({ "description": text, "text": text }),
                        );
                    }
                }
            }
            _ => cont(DBG_CONTINUE),
        }
    }

    fn continue_held(&mut self, trap: bool) {
        let eng = self.eng.as_mut().expect("engine");
        let Some(held) = eng.held.take() else { return };
        if trap {
            let mut c = eng.get_ctx(held.tid);
            c.EFlags |= 0x100;
            eng.set_ctx(held.tid, &c);
        }
        eng.running = true;
        unsafe { ContinueDebugEvent(held.pid, held.tid, held.status) };
    }

    fn on_breakpoint(&mut self, tid: u32, addr: u64, rsp: u64, rbp: u64) {
        let eng = self.eng.as_mut().expect("engine");
        let user: Vec<i64> = eng
            .user
            .iter()
            .filter(|b| b.addrs.contains(&addr))
            .map(|b| b.id)
            .collect();
        let mut accept_step = false;
        let mut back_to_stepping = false;
        if let Some(st) = eng.step.clone()
            && eng.temps.contains(&addr)
        {
            match (st.mode, st.sub) {
                (Mode::StepIn, Sub::Arrive) => accept_step = true,
                (Mode::StepIn, Sub::SkipOut { ret, rsp: entry }) => {
                    if addr == ret && rsp > entry {
                        back_to_stepping = true;
                    }
                }
                (Mode::Next, _) | (Mode::StepOut, _) => {
                    if Some(addr) == st.ret {
                        accept_step = rsp > st.rbp;
                    } else {
                        accept_step = rbp == st.rbp;
                    }
                }
                _ => {}
            }
        }
        if !user.is_empty() {
            self.stop("breakpoint", tid, json!({ "hitBreakpointIds": user }));
            return;
        }
        if accept_step {
            self.stop("step", tid, json!({}));
            return;
        }
        let eng = self.eng.as_mut().expect("engine");
        if back_to_stepping {
            if let Some(st) = eng.step.as_mut() {
                st.sub = Sub::Stepping;
            }
            eng.temps.remove(&addr);
        }
        // Not ours to stop at (e.g. a deeper recursive frame): step over it.
        let still = eng.wanted().contains(&addr);
        eng.reinsert = still.then_some(addr);
        let stepping = eng
            .step
            .as_ref()
            .is_some_and(|s| s.mode == Mode::StepIn && s.sub == Sub::Stepping);
        self.continue_held(still || stepping);
    }

    fn on_single_step(&mut self, tid: u32) {
        let eng = self.eng.as_mut().expect("engine");
        if let Some(a) = eng.reinsert.take()
            && eng.wanted().contains(&a)
        {
            eng.install(a);
        }
        let Some(mut st) = eng.step.clone() else {
            self.continue_held(false);
            return;
        };
        if st.mode != Mode::StepIn || st.sub != Sub::Stepping {
            self.continue_held(false);
            return;
        }
        let c = eng.get_ctx(tid);
        let rip = c.Rip;
        st.count += 1;
        let func = eng.func_at(rip).cloned();
        let row = eng.row_at(rip).cloned();
        if let (Some(f), true) = (&func, row.is_some()) {
            if f.start == rip {
                // Entered a runX function: run to the end of its prologue.
                if let Some(a) = eng.after_prologue(rip) {
                    st.sub = Sub::Arrive;
                    eng.temps.insert(a);
                    eng.step = Some(st);
                    eng.sync(None);
                    self.continue_held(false);
                    return;
                }
            }
            let r = row.unwrap();
            // A new row of the same frame, or back in the caller after `ret`.
            // A row of another line in the same frame, or back in the caller.
            let new_row = r.addr == rip && r.addr != st.row && r.line != st.line && c.Rbp == st.rbp;
            // After `ret` the stack pointer is above the saved frame pointer and the
            // return address (rbp + 16); the epilogue (`pop rbp`, `ret`) is not a stop.
            let returned = c.Rsp > st.rbp + 8;
            if new_row || returned || st.count > 2_000_000 {
                self.stop("step", tid, json!({}));
                return;
            }
        } else if row.is_none() {
            // Code without line information: run until it returns.
            if let Some(ret) = eng.read_u64(c.Rsp) {
                st.sub = Sub::SkipOut { ret, rsp: c.Rsp };
                eng.temps.insert(ret);
                eng.step = Some(st);
                eng.sync(None);
                self.continue_held(false);
                return;
            }
        }
        eng.step = Some(st);
        self.continue_held(true);
    }

    fn finish(&mut self, code: u32) {
        // Let the pipe readers deliver what the program wrote last.
        let deadline = std::time::Instant::now() + Duration::from_millis(300);
        while std::time::Instant::now() < deadline {
            match self.rx.recv_timeout(Duration::from_millis(30)) {
                Ok(Msg::Output(cat, text)) => self.out.output(cat, &text),
                Ok(other) => {
                    let _ = self.tx.send(other);
                    break;
                }
                Err(_) => break,
            }
        }
        self.out.event("exited", json!({ "exitCode": code as i32 }));
        self.out.event("terminated", json!({}));
    }

    fn lookup(&self, frame: usize, name: &str) -> Option<Val> {
        let eng = self.eng.as_ref()?;
        eng.locals(frame)
            .into_iter()
            .chain(eng.global_values())
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }

    fn handle(&mut self, req: Value) {
        let cmd = req["command"].as_str().unwrap_or("").to_string();
        let args = req["arguments"].clone();
        let running = self.eng.as_ref().is_some_and(|e| e.running);
        match cmd.as_str() {
            "initialize" => {
                self.out.respond(
                    &req,
                    json!({
                        "supportsConfigurationDoneRequest": true,
                        "supportsEvaluateForHovers": true,
                        "supportsTerminateRequest": true,
                        "supportsSetVariable": false,
                        "supportsConditionalBreakpoints": false,
                        "supportsStepBack": false,
                        "exceptionBreakpointFilters": [],
                    }),
                );
            }
            "launch" => match self.launch(&req) {
                Ok(()) => {
                    self.out.respond(&req, json!({}));
                    for b in std::mem::take(&mut self.pending_bps) {
                        // Re-resolve breakpoints sent before the program existed.
                        let mut b = b;
                        b["seq"] = json!(0);
                        let resolved = self.resolve_silent(&b);
                        self.out.event("breakpoint", resolved);
                    }
                    self.out.event("initialized", json!({}));
                }
                Err(e) => {
                    self.out.fail(&req, &e);
                }
            },
            "attach" => self.out.fail(&req, "attach is not supported; use launch"),
            "setBreakpoints" => self.set_breakpoints(&req),
            "setExceptionBreakpoints" | "setFunctionBreakpoints" => {
                self.out.respond(&req, json!({ "breakpoints": [] }))
            }
            "configurationDone" => {
                self.out.respond(&req, json!({}));
                if let Some(eng) = self.eng.as_mut() {
                    eng.configured = true;
                    if eng.stop_on_entry
                        && let Some(main) =
                            eng.funcs.iter().find(|f| f.name == "runx_main").cloned()
                        && let Some(a) = eng.after_prologue(main.start)
                    {
                        eng.temps.insert(a);
                        eng.step = Some(Step {
                            mode: Mode::StepIn,
                            sub: Sub::Arrive,
                            rbp: 0,
                            row: 0,
                            line: 0,
                            ret: None,
                            count: 0,
                        });
                        eng.sync(None);
                        let held = eng.held.take();
                        if let Some(h) = held {
                            eng.running = true;
                            unsafe { ContinueDebugEvent(h.pid, h.tid, h.status) };
                        }
                        return;
                    }
                    self.resume(Mode::Continue);
                }
            }
            "threads" => {
                let tid = self.eng.as_ref().map(|e| e.main_tid).unwrap_or(1);
                self.out
                    .respond(&req, json!({ "threads": [{ "id": tid, "name": "main" }] }));
            }
            "stackTrace" => {
                let Some(eng) = self.eng.as_ref().filter(|e| !e.running) else {
                    self.out.fail(&req, "the program is running");
                    return;
                };
                let start = args["startFrame"].as_u64().unwrap_or(0) as usize;
                let levels = args["levels"].as_u64().filter(|l| *l > 0).unwrap_or(10_000) as usize;
                let frames: Vec<Value> = eng
                    .frames
                    .iter()
                    .enumerate()
                    .skip(start)
                    .take(levels)
                    .map(|(i, f)| {
                        let name = if f.func == "runx_main" { "--main".to_string() } else { f.func.clone() };
                        json!({
                            "id": i + 1,
                            "name": name,
                            "line": f.line,
                            "column": 1,
                            "source": {
                                "name": Path::new(&f.file).file_name().map(|n| n.to_string_lossy().to_string()),
                                "path": f.file,
                            },
                            "instructionPointerReference": format!("0x{:x}", f.pc),
                        })
                    })
                    .collect();
                self.out.respond(
                    &req,
                    json!({ "stackFrames": frames, "totalFrames": eng.frames.len() }),
                );
            }
            "scopes" => {
                let fid = args["frameId"].as_u64().unwrap_or(1) as usize;
                self.out.respond(
                    &req,
                    json!({ "scopes": [
                        { "name": "Locals", "presentationHint": "locals", "variablesReference": 1000 + fid, "expensive": false },
                        { "name": "Globals", "variablesReference": 1, "expensive": false },
                    ]}),
                );
            }
            "variables" => {
                let Some(eng) = self.eng.as_ref().filter(|e| !e.running) else {
                    self.out.respond(&req, json!({ "variables": [] }));
                    return;
                };
                let r = args["variablesReference"].as_u64().unwrap_or(0) as usize;
                let vals = if r == 1 {
                    eng.global_values()
                } else if r > 1000 {
                    eng.locals(r - 1001)
                } else {
                    Vec::new()
                };
                let vars: Vec<Value> = vals
                    .into_iter()
                    .map(|(n, v)| json!({ "name": n, "value": v.display(), "type": v.type_name(), "variablesReference": 0 }))
                    .collect();
                self.out.respond(&req, json!({ "variables": vars }));
            }
            "evaluate" => {
                if running {
                    self.out
                        .fail(&req, "the program is running; pause it first");
                    return;
                }
                let frame = args["frameId"].as_u64().unwrap_or(1).saturating_sub(1) as usize;
                let text = args["expression"].as_str().unwrap_or("");
                match eval::eval(text, &|n| self.lookup(frame, n)) {
                    Ok(v) => self.out.respond(
                        &req,
                        json!({ "result": v.display(), "type": v.type_name(), "variablesReference": 0 }),
                    ),
                    Err(e) => self.out.fail(&req, &e),
                }
            }
            "continue" | "next" | "stepIn" | "stepOut" => {
                if running || self.eng.as_ref().is_none_or(|e| e.held.is_none()) {
                    self.out.fail(&req, "the program is not stopped");
                    return;
                }
                let body = if cmd == "continue" {
                    json!({ "allThreadsContinued": true })
                } else {
                    json!({})
                };
                self.out.respond(&req, body);
                self.resume(match cmd.as_str() {
                    "continue" => Mode::Continue,
                    "next" => Mode::Next,
                    "stepIn" => Mode::StepIn,
                    _ => Mode::StepOut,
                });
            }
            "pause" => {
                if let Some(eng) = self.eng.as_ref().filter(|e| e.running) {
                    unsafe { DebugBreakProcess(eng.hp) };
                }
                self.out.respond(&req, json!({}));
            }
            "disconnect" | "terminate" => {
                self.kill();
                self.out.respond(&req, json!({}));
                if cmd == "disconnect" {
                    self.done = true;
                }
            }
            "source" => self
                .out
                .fail(&req, "source is not available; open the .rux file"),
            _ => self.out.fail(&req, &format!("unsupported request `{cmd}`")),
        }
    }

    fn resolve_silent(&mut self, req: &Value) -> Value {
        // Reuse setBreakpoints, capturing nothing: answer through a breakpoint event.
        let path = req["arguments"]["source"]["path"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let lines: Vec<u32> = req["arguments"]["breakpoints"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|b| b["line"].as_u64())
                    .map(|l| l as u32)
                    .collect()
            })
            .unwrap_or_default();
        let eng = self.eng.as_mut().expect("engine");
        let mut last = json!({});
        for line in lines {
            self.next_bp_id += 1;
            if let Some((actual, addrs)) = eng.resolve(&path, line) {
                eng.user.push(UserBp {
                    id: self.next_bp_id,
                    file: path.clone(),
                    addrs,
                });
                last = json!({ "reason": "new", "breakpoint": { "id": self.next_bp_id, "verified": true, "line": actual, "source": { "path": path } } });
            }
        }
        last
    }

    fn kill(&mut self) {
        let Some(eng) = self.eng.as_mut() else { return };
        if eng.exit_code.is_some() {
            return;
        }
        unsafe { TerminateProcess(eng.hp, 1) };
        if let Some(h) = eng.held.take() {
            unsafe { ContinueDebugEvent(h.pid, h.tid, DBG_CONTINUE) };
        }
        // Drain events until the process is gone.
        for _ in 0..200 {
            let mut ev: DEBUG_EVENT = unsafe { std::mem::zeroed() };
            if unsafe { WaitForDebugEvent(&mut ev, 50) } == 0 {
                continue;
            }
            if ev.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT {
                let code = unsafe { ev.u.ExitProcess.dwExitCode };
                unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE) };
                eng.exit_code = Some(code);
                unsafe { SymCleanup(eng.hp) };
                self.finish(code);
                return;
            }
            unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE) };
        }
    }

    fn main_loop(&mut self) {
        while !self.done {
            let running = self
                .eng
                .as_ref()
                .is_some_and(|e| e.running && e.exit_code.is_none());
            if running {
                let mut ev: DEBUG_EVENT = unsafe { std::mem::zeroed() };
                if unsafe { WaitForDebugEvent(&mut ev, 15) } != 0 {
                    self.on_event(&ev);
                }
                while let Ok(m) = self.rx.try_recv() {
                    self.dispatch(m);
                    if self.done {
                        return;
                    }
                }
            } else {
                match self.rx.recv_timeout(Duration::from_millis(200)) {
                    Ok(m) => self.dispatch(m),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            }
        }
    }

    fn dispatch(&mut self, m: Msg) {
        match m {
            Msg::Req(r) if r["type"] == "request" => self.handle(r),
            Msg::Req(_) => {}
            Msg::Output(cat, text) => self.out.output(cat, &text),
            Msg::InputClosed => {
                self.kill();
                self.done = true;
            }
        }
    }
}

pub fn run(out: Out) -> i32 {
    let (tx, rx) = mpsc::channel();
    let t = tx.clone();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut r = stdin.lock();
        while let Ok(Some(m)) = crate::rpc::read_message(&mut r) {
            if t.send(Msg::Req(m)).is_err() {
                return;
            }
        }
        let _ = t.send(Msg::InputClosed);
    });
    let mut s = Session {
        out,
        rx,
        tx,
        eng: None,
        pending_bps: Vec::new(),
        next_bp_id: 0,
        done: false,
    };
    s.main_loop();
    0
}
