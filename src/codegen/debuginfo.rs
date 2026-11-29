//! Debug information for debug builds (`--profile debug`).
//!
//! In a debug build every local variable lives in its own stack slot at a fixed
//! offset from the frame pointer, frame pointers are always kept, and each
//! statement carries its source line (Cranelift source locations). From that the
//! compiler writes:
//!
//! - **DWARF 4** (`.debug_info`, `.debug_abbrev`, `.debug_line`, `.debug_str`,
//!   `.debug_ranges`) into ELF and Mach-O object files: a compile unit, one
//!   `DW_TAG_subprogram` per function with `DW_AT_frame_base` = the frame pointer,
//!   and `DW_TAG_formal_parameter` / `DW_TAG_variable` entries located with
//!   `DW_OP_fbreg`. Types: `int` (signed, 8 bytes), `bool` (boolean, 1 byte) and
//!   `string` (a struct of `ptr: char*` and `len: int`).
//! - **CodeView** (`.debug$S`, `.debug$T`) into COFF object files: `S_GPROC32`,
//!   `S_FRAMEPROC`, `S_REGREL32` (frame-pointer relative locals), a line table and a
//!   SHA-256 file checksum. `link.exe /DEBUG` turns it into a PDB.

use std::path::PathBuf;

use cranelift_codegen::ir::StackSlot;
use cranelift_module::FuncId;
use cranelift_object::ObjectProduct;
use gimli::write::{
    Address, AttributeValue, DwarfUnit, EndianVec, Expression, LineProgram, LineString, Range,
    RangeList, RelocateWriter, Relocation, RelocationTarget, Sections, Writer,
};
use gimli::{Encoding, Format, LineEncoding, LittleEndian, Register, constants as dw};
use object::write::{Object, SectionId, SymbolId};
use object::{RelocationEncoding, RelocationFlags, RelocationKind, SectionKind};

use super::CompiledInfo;
use crate::ir::{IrStruct, IrType};
use crate::target::{Arch, Os, Target};
use crate::types::Elem;

/// The source file a debug build describes.
#[derive(Clone, Debug)]
pub struct DebugSource {
    /// Absolute path and bytes of every source file, indexed by `Span::file`
    /// (debuggers match breakpoints against the path; CodeView stores a SHA-256).
    pub files: Vec<(PathBuf, Vec<u8>)>,
    /// The directory the compiler ran in.
    pub comp_dir: PathBuf,
}

/// File index that marks the prologue region (frame setup, parameter stores): it
/// becomes the declaration line, and the body starts with a row of its own, so a
/// debugger stopping "after the prologue" sees the parameters already stored.
pub const PROLOGUE_FILE: u32 = 0x7f;

/// Cranelift source-location bits: file index in the top 7 bits, line below.
pub fn loc_bits(file: u32, line: u32) -> u32 {
    ((file & 0x7f) << 24) | (line & 0x00ff_ffff)
}

/// The line number stored by [`loc_bits`].
pub fn loc_line(bits: u32) -> u32 {
    bits & 0x00ff_ffff
}

/// The file index stored by [`loc_bits`].
pub fn loc_file(bits: u32) -> u32 {
    (bits >> 24) & 0x7f
}

/// A variable of a debug build: where it lives relative to the frame pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarDebug {
    pub name: String,
    pub ty: IrType,
    /// Offset from the frame pointer (negative: below it).
    pub fp_offset: i32,
    pub param: bool,
}

/// Debug facts of one compiled function.
#[derive(Clone, Debug)]
pub struct FuncDebug {
    pub(crate) func: FuncId,
    /// Source name (`runx_main` for the entry point).
    pub name: String,
    /// Line of the declaration.
    pub line: u32,
    /// Machine-code size in bytes.
    pub size: u32,
    /// (code offset, file, line), sorted by offset; the first row is at offset 0.
    pub rows: Vec<(u32, u32, u32)>,
    pub vars: Vec<VarDebug>,
    pub ret: Option<IrType>,
}

impl FuncDebug {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        func: FuncId,
        name: String,
        line: u32,
        n_params: usize,
        ret: Option<IrType>,
        locals: &[IrType],
        names: &[String],
        slots: &[Option<StackSlot>],
        info: CompiledInfo,
    ) -> FuncDebug {
        // One row for the prologue at offset 0, then the body rows.
        let first_file = info
            .rows
            .iter()
            .map(|(_, b)| loc_file(*b))
            .find(|f| *f != PROLOGUE_FILE)
            .unwrap_or(0);
        let mut rows: Vec<(u32, u32, u32)> = vec![(0, first_file, line)];
        for (off, bits) in &info.rows {
            if loc_file(*bits) == PROLOGUE_FILE {
                continue;
            }
            let row = (*off, loc_file(*bits), loc_line(*bits));
            match rows.last() {
                Some(last) if last.0 == row.0 => {
                    *rows.last_mut().unwrap() = row;
                }
                // Consecutive body rows of the same line are one row (the first
                // body row stays separate from the prologue row).
                Some(last) if rows.len() > 1 && last.1 == row.1 && last.2 == row.2 => {}
                _ => rows.push(row),
            }
        }
        if rows.len() > 1 && rows[1].0 == 0 {
            // No prologue code at all: the body row replaces the prologue row.
            rows.remove(0);
        }
        let fp = info.frame.frame_to_fp_offset as i64;
        let vars = locals
            .iter()
            .enumerate()
            .filter_map(|(i, ty)| {
                let name = names.get(i).filter(|n| !n.is_empty())?;
                let slot = slots.get(i).copied().flatten()?;
                let off = info.frame.stackslots[slot].offset as i64 - fp;
                Some(VarDebug {
                    name: name.clone(),
                    ty: *ty,
                    fp_offset: off as i32,
                    param: i < n_params,
                })
            })
            .collect();
        FuncDebug {
            func,
            name,
            line,
            size: info.size,
            rows,
            vars,
            ret,
        }
    }
}

/// A global variable of a debug build (stored in the data section).
#[derive(Clone, Debug)]
pub(crate) struct GlobalDebug {
    pub name: String,
    pub ty: IrType,
    pub symbol: SymbolId,
}

/// Add debug sections for `funcs` and `globals` to the object file.
pub(crate) fn emit(
    product: &mut ObjectProduct,
    target: Target,
    src: &DebugSource,
    funcs: &[FuncDebug],
    globals: &[GlobalDebug],
    structs: &[IrStruct],
) -> Result<(), String> {
    // Address symbols: functions first, then globals.
    let syms: Vec<SymbolId> = funcs
        .iter()
        .map(|f| product.function_symbol(f.func))
        .chain(globals.iter().map(|g| g.symbol))
        .collect();
    match target.os {
        Os::Windows => codeview(
            &mut product.object,
            target,
            src,
            funcs,
            globals,
            structs,
            &syms,
        ),
        Os::Linux | Os::MacOs => dwarf(
            &mut product.object,
            target,
            src,
            funcs,
            globals,
            structs,
            &syms,
        ),
    }
}

// ───────────────────────────── DWARF ─────────────────────────────

/// A section being written, with the relocations it needs.
#[derive(Clone)]
struct RelocSection {
    data: EndianVec<LittleEndian>,
    relocs: Vec<Relocation>,
}

impl RelocateWriter for RelocSection {
    type Writer = EndianVec<LittleEndian>;
    fn writer(&self) -> &Self::Writer {
        &self.data
    }
    fn writer_mut(&mut self) -> &mut Self::Writer {
        &mut self.data
    }
    fn relocate(&mut self, r: Relocation) {
        self.relocs.push(r);
    }
}

fn dwarf_register(arch: Arch) -> Register {
    match arch {
        Arch::X86_64 => Register(6),   // rbp
        Arch::Aarch64 => Register(29), // x29 (frame pointer)
    }
}

fn dwarf(
    obj: &mut Object<'static>,
    target: Target,
    src: &DebugSource,
    funcs: &[FuncDebug],
    globals: &[GlobalDebug],
    structs: &[IrStruct],
    syms: &[SymbolId],
) -> Result<(), String> {
    let e = |e: gimli::write::Error| format!("failed to write DWARF: {e}");
    let encoding = Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    };
    let mut dwarf = DwarfUnit::new(encoding);
    let split = |p: &std::path::Path| {
        (
            p.parent()
                .map(|d| d.to_string_lossy().to_string())
                .unwrap_or_default(),
            p.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "main.rux".into()),
        )
    };
    let entry = src.files.first().map(|f| f.0.clone()).unwrap_or_default();
    let (dir, name) = split(&entry);
    let mut lp = LineProgram::new(
        encoding,
        LineEncoding::default(),
        LineString::String(dir.into_bytes()),
        None,
        LineString::String(name.into_bytes()),
        None,
    );
    // One file entry per source file (index = Span::file).
    let file_ids: Vec<gimli::write::FileId> = src
        .files
        .iter()
        .map(|(p, _)| {
            let (d, n) = split(p);
            let dir_id = lp.add_directory(LineString::String(d.into_bytes()));
            lp.add_file(LineString::String(n.into_bytes()), dir_id, None)
        })
        .collect();
    let file_of = |f: u32| file_ids.get(f as usize).copied().unwrap_or(file_ids[0]);
    for (i, f) in funcs.iter().enumerate() {
        lp.begin_sequence(Some(Address::Symbol {
            symbol: i,
            addend: 0,
        }));
        for (n, (off, file, line)) in f.rows.iter().enumerate() {
            let row = lp.row();
            row.address_offset = *off as u64;
            row.file = file_of(*file);
            row.line = *line as u64;
            row.is_statement = true;
            row.prologue_end = n == 1;
            lp.generate_row();
        }
        lp.end_sequence(f.size as u64);
    }
    dwarf.unit.line_program = lp;

    let ranges = RangeList(
        funcs
            .iter()
            .enumerate()
            .map(|(i, f)| Range::StartLength {
                begin: Address::Symbol {
                    symbol: i,
                    addend: 0,
                },
                length: f.size as u64,
            })
            .collect(),
    );
    let ranges = dwarf.unit.ranges.add(ranges);
    let root = dwarf.unit.root();
    {
        let cu = dwarf.unit.get_mut(root);
        let producer = format!("runxc {}", crate::VERSION);
        cu.set(
            dw::DW_AT_producer,
            AttributeValue::String(producer.into_bytes()),
        );
        cu.set(
            dw::DW_AT_language,
            AttributeValue::Language(dw::DW_LANG_C99),
        );
        cu.set(
            dw::DW_AT_name,
            AttributeValue::String(entry.to_string_lossy().as_bytes().to_vec()),
        );
        cu.set(
            dw::DW_AT_comp_dir,
            AttributeValue::String(src.comp_dir.to_string_lossy().as_bytes().to_vec()),
        );
        cu.set(
            dw::DW_AT_low_pc,
            AttributeValue::Address(Address::Constant(0)),
        );
        cu.set(dw::DW_AT_ranges, AttributeValue::RangeListRef(ranges));
    }

    // Types.
    let base = |dwarf: &mut DwarfUnit, name: &str, enc, size| {
        let id = dwarf.unit.add(root, dw::DW_TAG_base_type);
        let d = dwarf.unit.get_mut(id);
        d.set(
            dw::DW_AT_name,
            AttributeValue::String(name.as_bytes().to_vec()),
        );
        d.set(dw::DW_AT_encoding, AttributeValue::Encoding(enc));
        d.set(dw::DW_AT_byte_size, AttributeValue::Data1(size));
        id
    };
    let t_int = base(&mut dwarf, "int", dw::DW_ATE_signed, 8);
    let t_bool = base(&mut dwarf, "bool", dw::DW_ATE_boolean, 1);
    let t_char = base(&mut dwarf, "char", dw::DW_ATE_unsigned_char, 1);
    let t_ptr = dwarf.unit.add(root, dw::DW_TAG_pointer_type);
    {
        let d = dwarf.unit.get_mut(t_ptr);
        d.set(dw::DW_AT_type, AttributeValue::UnitRef(t_char));
        d.set(dw::DW_AT_byte_size, AttributeValue::Data1(8));
    }
    let t_str = dwarf.unit.add(root, dw::DW_TAG_structure_type);
    {
        let d = dwarf.unit.get_mut(t_str);
        d.set(dw::DW_AT_name, AttributeValue::String(b"string".to_vec()));
        d.set(dw::DW_AT_byte_size, AttributeValue::Data1(16));
    }
    for (name, ty, off) in [("ptr", t_ptr, 0u8), ("len", t_int, 8u8)] {
        let m = dwarf.unit.add(t_str, dw::DW_TAG_member);
        let d = dwarf.unit.get_mut(m);
        d.set(
            dw::DW_AT_name,
            AttributeValue::String(name.as_bytes().to_vec()),
        );
        d.set(dw::DW_AT_type, AttributeValue::UnitRef(ty));
        d.set(dw::DW_AT_data_member_location, AttributeValue::Data1(off));
    }
    // Arrays: a pointer to the header `struct "int[]" { len, cap, data }` where
    // `data` points to the first element.
    let mut arr_types = Vec::new();
    for (e, name, elem_ty) in [
        (Elem::Int, "int[]", t_int),
        (Elem::Bool, "bool[]", t_bool),
        (Elem::Str, "string[]", t_str),
    ] {
        let hdr = dwarf.unit.add(root, dw::DW_TAG_structure_type);
        {
            let d = dwarf.unit.get_mut(hdr);
            d.set(
                dw::DW_AT_name,
                AttributeValue::String(name.as_bytes().to_vec()),
            );
            d.set(dw::DW_AT_byte_size, AttributeValue::Data1(24));
        }
        let elem_ptr = dwarf.unit.add(root, dw::DW_TAG_pointer_type);
        {
            let d = dwarf.unit.get_mut(elem_ptr);
            d.set(dw::DW_AT_type, AttributeValue::UnitRef(elem_ty));
            d.set(dw::DW_AT_byte_size, AttributeValue::Data1(8));
        }
        for (mname, ty, off) in [
            ("len", t_int, 0u8),
            ("cap", t_int, 8u8),
            ("data", elem_ptr, 16u8),
        ] {
            let m = dwarf.unit.add(hdr, dw::DW_TAG_member);
            let d = dwarf.unit.get_mut(m);
            d.set(
                dw::DW_AT_name,
                AttributeValue::String(mname.as_bytes().to_vec()),
            );
            d.set(dw::DW_AT_type, AttributeValue::UnitRef(ty));
            d.set(dw::DW_AT_data_member_location, AttributeValue::Data1(off));
        }
        let p = dwarf.unit.add(root, dw::DW_TAG_pointer_type);
        {
            let d = dwarf.unit.get_mut(p);
            d.set(dw::DW_AT_type, AttributeValue::UnitRef(hdr));
            d.set(dw::DW_AT_byte_size, AttributeValue::Data1(8));
        }
        arr_types.push((e, p));
    }
    let type_of = |t: IrType| match t {
        IrType::I64 => t_int,
        IrType::Bool => t_bool,
        IrType::Str => t_str,
        IrType::Arr(e) => arr_types
            .iter()
            .find(|(x, _)| *x == e)
            .map(|(_, p)| *p)
            .unwrap(),
        IrType::Struct(_) => t_int, // replaced below
    };
    // Structs: a pointer to `struct Name { fields }` (all DIEs first, so fields can
    // refer to any struct).
    let mut struct_dies = Vec::new();
    for s in structs {
        let die = dwarf.unit.add(root, dw::DW_TAG_structure_type);
        let p = dwarf.unit.add(root, dw::DW_TAG_pointer_type);
        let (_, size) = s.layout();
        {
            let d = dwarf.unit.get_mut(die);
            d.set(
                dw::DW_AT_name,
                AttributeValue::String(s.name.as_bytes().to_vec()),
            );
            d.set(
                dw::DW_AT_byte_size,
                AttributeValue::Udata(size.max(8) as u64),
            );
        }
        {
            let d = dwarf.unit.get_mut(p);
            d.set(dw::DW_AT_type, AttributeValue::UnitRef(die));
            d.set(dw::DW_AT_byte_size, AttributeValue::Data1(8));
        }
        struct_dies.push((die, p));
    }
    let type_of = |t: IrType| match t {
        IrType::Struct(id) => struct_dies[id as usize].1,
        other => type_of(other),
    };
    for (s, (die, _)) in structs.iter().zip(&struct_dies) {
        let (offs, _) = s.layout();
        for ((name, ty), off) in s.fields.iter().zip(offs) {
            let m = dwarf.unit.add(*die, dw::DW_TAG_member);
            let d = dwarf.unit.get_mut(m);
            d.set(
                dw::DW_AT_name,
                AttributeValue::String(name.as_bytes().to_vec()),
            );
            d.set(dw::DW_AT_type, AttributeValue::UnitRef(type_of(*ty)));
            d.set(
                dw::DW_AT_data_member_location,
                AttributeValue::Udata(off as u64),
            );
        }
    }

    for (k, g) in globals.iter().enumerate() {
        let id = dwarf.unit.add(root, dw::DW_TAG_variable);
        let d = dwarf.unit.get_mut(id);
        d.set(
            dw::DW_AT_name,
            AttributeValue::String(g.name.as_bytes().to_vec()),
        );
        d.set(dw::DW_AT_type, AttributeValue::UnitRef(type_of(g.ty)));
        d.set(dw::DW_AT_external, AttributeValue::Flag(true));
        let mut loc = Expression::new();
        loc.op_addr(Address::Symbol {
            symbol: funcs.len() + k,
            addend: 0,
        });
        d.set(dw::DW_AT_location, AttributeValue::Exprloc(loc));
    }

    let fp = dwarf_register(target.arch);
    for (i, f) in funcs.iter().enumerate() {
        let sp = dwarf.unit.add(root, dw::DW_TAG_subprogram);
        {
            let d = dwarf.unit.get_mut(sp);
            d.set(
                dw::DW_AT_name,
                AttributeValue::String(f.name.as_bytes().to_vec()),
            );
            d.set(
                dw::DW_AT_low_pc,
                AttributeValue::Address(Address::Symbol {
                    symbol: i,
                    addend: 0,
                }),
            );
            d.set(dw::DW_AT_high_pc, AttributeValue::Udata(f.size as u64));
            let mut fb = Expression::new();
            fb.op_reg(fp);
            d.set(dw::DW_AT_frame_base, AttributeValue::Exprloc(fb));
            d.set(
                dw::DW_AT_decl_file,
                AttributeValue::FileIndex(Some(file_of(f.rows[0].1))),
            );
            d.set(dw::DW_AT_decl_line, AttributeValue::Udata(f.line as u64));
            d.set(dw::DW_AT_external, AttributeValue::Flag(true));
            if let Some(r) = f.ret {
                d.set(dw::DW_AT_type, AttributeValue::UnitRef(type_of(r)));
            }
        }
        for v in &f.vars {
            let tag = if v.param {
                dw::DW_TAG_formal_parameter
            } else {
                dw::DW_TAG_variable
            };
            let id = dwarf.unit.add(sp, tag);
            let d = dwarf.unit.get_mut(id);
            d.set(
                dw::DW_AT_name,
                AttributeValue::String(v.name.as_bytes().to_vec()),
            );
            d.set(dw::DW_AT_type, AttributeValue::UnitRef(type_of(v.ty)));
            let mut loc = Expression::new();
            loc.op_fbreg(v.fp_offset as i64);
            d.set(dw::DW_AT_location, AttributeValue::Exprloc(loc));
            d.set(
                dw::DW_AT_decl_file,
                AttributeValue::FileIndex(Some(file_of(f.rows[0].1))),
            );
            d.set(dw::DW_AT_decl_line, AttributeValue::Udata(f.line as u64));
        }
    }

    let mut sections = Sections::new(RelocSection {
        data: EndianVec::new(LittleEndian),
        relocs: Vec::new(),
    });
    dwarf.write(&mut sections).map_err(e)?;

    let macho = target.os == Os::MacOs;
    // Mach-O, as clang writes it (checked with `otool -r` / `dwarfdump` on macOS):
    // a DWARF address is a section-based (non-extern) relocation whose stored value
    // is the full object-file address (section address + offset); dsymutil maps it
    // to the executable through the debug map. ELF: a symbol relocation, addend 0.
    let (reloc_syms, object_addr): (Vec<SymbolId>, Vec<u64>) = if macho {
        let addrs = macho_object_addresses(obj, syms)?;
        let secs = syms
            .iter()
            .map(|s| match obj.symbol(*s).section {
                object::write::SymbolSection::Section(sid) => Ok(obj.section_symbol(sid)),
                _ => Err("a debug symbol has no section".to_string()),
            })
            .collect::<Result<Vec<_>, _>>()?;
        (secs, addrs)
    } else {
        (syms.to_vec(), vec![0; syms.len()])
    };
    let segment = if macho {
        b"__DWARF".to_vec()
    } else {
        Vec::new()
    };
    let mut out: Vec<(gimli::SectionId, RelocSection)> = Vec::new();
    sections.for_each(|id, s| -> Result<(), String> {
        let s: &RelocSection = s;
        if !s.data.slice().is_empty() {
            out.push((id, s.clone()));
        }
        Ok(())
    })?;
    for (id, mut s) in out {
        // References between debug sections: there is exactly one object file per
        // executable, so a section offset in the object is the final offset. Mach-O
        // never relocates them; for ELF they are written as plain values too.
        let mut addr_relocs = Vec::new();
        for r in &s.relocs {
            match r.target {
                RelocationTarget::Section(_) => {
                    s.data
                        .write_udata_at(r.offset, r.addend as u64, r.size)
                        .map_err(e)?;
                }
                RelocationTarget::Symbol(sym) => {
                    addr_relocs.push((r.offset, sym, r.addend, r.size))
                }
            }
        }
        let name = if macho {
            format!("__{}", &id.name()[1..])
        } else {
            id.name().to_string()
        };
        let sec = obj.add_section(segment.clone(), name.into_bytes(), SectionKind::Debug);
        obj.set_section_data(sec, s.data.into_vec(), 1);
        for (offset, sym, addend, size) in addr_relocs {
            obj.add_relocation(
                sec,
                object::write::Relocation {
                    offset: offset as u64,
                    symbol: reloc_syms[sym],
                    addend: addend + object_addr[sym] as i64,
                    flags: RelocationFlags::Generic {
                        kind: RelocationKind::Absolute,
                        encoding: RelocationEncoding::Generic,
                        size: size * 8,
                    },
                },
            )
            .map_err(|e| format!("failed to add a DWARF relocation: {e}"))?;
        }
    }
    Ok(())
}

/// Object-file address of each symbol (section address + value) in the Mach-O file
/// as it will be written: lay the object out once before any debug section exists
/// (debug sections come last, so nothing before them moves) and read it back.
fn macho_object_addresses(obj: &Object<'static>, syms: &[SymbolId]) -> Result<Vec<u64>, String> {
    use object::read::{Object as _, ObjectSection as _};
    let bytes = obj
        .write()
        .map_err(|e| format!("failed to lay out the Mach-O object: {e}"))?;
    let file = object::read::macho::MachOFile64::<object::Endianness>::parse(&*bytes)
        .map_err(|e| format!("failed to read back the Mach-O object: {e}"))?;
    syms.iter()
        .map(|id| {
            let sym = obj.symbol(*id);
            let object::write::SymbolSection::Section(sid) = sym.section else {
                return Err("a debug symbol has no section".to_string());
            };
            let sec = obj.section(sid);
            let (seg, name) = (sec.segment().unwrap_or(""), sec.name().unwrap_or(""));
            let addr = file
                .sections()
                .find(|s| {
                    s.name_bytes().ok() == Some(name.as_bytes())
                        && s.segment_name_bytes().ok().flatten() == Some(seg.as_bytes())
                })
                .map(|s| s.address())
                .ok_or("cannot find a Mach-O section for debug information")?;
            Ok(addr + sym.value)
        })
        .collect()
}

// ─────────────────────────── CodeView ───────────────────────────

const CV_SIGNATURE_C13: u32 = 4;
const DEBUG_S_SYMBOLS: u32 = 0xF1;
const DEBUG_S_LINES: u32 = 0xF2;
const DEBUG_S_STRINGTABLE: u32 = 0xF3;
const DEBUG_S_FILECHKSMS: u32 = 0xF4;

const S_END: u16 = 0x0006;
const S_FRAMEPROC: u16 = 0x1012;
const S_OBJNAME: u16 = 0x1101;
const S_GPROC32: u16 = 0x1110;
const S_REGREL32: u16 = 0x1111;
const S_COMPILE3: u16 = 0x113C;
const S_GDATA32: u16 = 0x110D;

const LF_FIELDLIST: u16 = 0x1203;
const LF_STRUCTURE: u16 = 0x1505;
const LF_MEMBER: u16 = 0x150D;

/// Predefined CodeView types.
pub const T_INT8: u32 = 0x0076; // 64-bit signed integer
pub const T_BOOL08: u32 = 0x0030;
pub const T_64PCHAR: u32 = 0x0610;
/// The first user-defined type index: `LF_FIELDLIST` of `string`, then `LF_STRUCTURE`.
const T_STRING: u32 = 0x1001;

const CV_AMD64_RBP: u16 = 334;
const CV_ARM64_FP: u16 = 29;

fn u16le(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn u32le(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn cstr(b: &mut Vec<u8>, s: &str) {
    b.extend_from_slice(s.as_bytes());
    b.push(0);
}

/// A symbol record (`reclen`, `kind`, payload), zero-padded to 4 bytes.
fn sym_record(out: &mut Vec<u8>, kind: u16, payload: &[u8]) {
    let mut body = payload.to_vec();
    while !(body.len() + 4).is_multiple_of(4) {
        body.push(0);
    }
    u16le(out, (body.len() + 2) as u16);
    u16le(out, kind);
    out.extend_from_slice(&body);
}

/// A type record, padded with `LF_PAD` bytes to 4 bytes.
fn type_record(out: &mut Vec<u8>, leaf: u16, payload: &[u8]) {
    let mut body = payload.to_vec();
    while !(body.len() + 4).is_multiple_of(4) {
        let left = 4 - (body.len() + 4) % 4;
        body.push(0xF0 + left as u8);
    }
    u16le(out, (body.len() + 2) as u16);
    u16le(out, leaf);
    out.extend_from_slice(&body);
}

fn subsection(out: &mut Vec<u8>, kind: u32, data: &[u8]) {
    u32le(out, kind);
    u32le(out, data.len() as u32);
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

/// The CodeView type of a runX type. Arrays: an `LF_POINTER` (0x1004, 0x1007,
/// 0x100A) to `struct "int[]" { len, cap, data }` (see `codeview`).
pub fn cv_type(t: IrType) -> u32 {
    match t {
        IrType::I64 => T_INT8,
        IrType::Bool => T_BOOL08,
        IrType::Str => T_STRING,
        IrType::Arr(Elem::Int) => 0x1004,
        IrType::Arr(Elem::Bool) => 0x1007,
        IrType::Arr(Elem::Str) => 0x100A,
        // Struct k: field list 0x100B + 3k, structure + 1, pointer + 2.
        IrType::Struct(k) => 0x100D + 3 * k,
    }
}

const LF_POINTER: u16 = 0x1002;
const T_64PVOID: u32 = 0x0603;

fn codeview(
    obj: &mut Object<'static>,
    target: Target,
    src: &DebugSource,
    funcs: &[FuncDebug],
    globals: &[GlobalDebug],
    structs: &[IrStruct],
    syms: &[SymbolId],
) -> Result<(), String> {
    use sha2::Digest;
    let (secrel, section, machine, fp_reg) = match target.arch {
        Arch::X86_64 => (
            object::pe::IMAGE_REL_AMD64_SECREL,
            object::pe::IMAGE_REL_AMD64_SECTION,
            0xD0u16,
            CV_AMD64_RBP,
        ),
        Arch::Aarch64 => (
            object::pe::IMAGE_REL_ARM64_SECREL,
            object::pe::IMAGE_REL_ARM64_SECTION,
            0xF6u16,
            CV_ARM64_FP,
        ),
    };

    // .debug$T: the `string` struct { ptr: char*, len: int }.
    let mut types = Vec::new();
    u32le(&mut types, CV_SIGNATURE_C13);
    let mut fields = Vec::new();
    for (name, ty, off) in [("ptr", T_64PCHAR, 0u16), ("len", T_INT8, 8u16)] {
        u16le(&mut fields, LF_MEMBER);
        u16le(&mut fields, 3); // public
        u32le(&mut fields, ty);
        u16le(&mut fields, off);
        cstr(&mut fields, name);
        while fields.len() % 4 != 0 {
            let left = 4 - fields.len() % 4;
            fields.push(0xF0 + left as u8);
        }
    }
    type_record(&mut types, LF_FIELDLIST, &fields); // 0x1000
    let mut st = Vec::new();
    u16le(&mut st, 2); // member count
    u16le(&mut st, 0); // properties
    u32le(&mut st, 0x1000); // field list
    u32le(&mut st, 0); // derived
    u32le(&mut st, 0); // vshape
    u16le(&mut st, 16); // size
    cstr(&mut st, "string");
    type_record(&mut types, LF_STRUCTURE, &st); // 0x1001
    // Array headers: field list, structure, pointer (3 records per element type).
    for name in ["int[]", "bool[]", "string[]"] {
        let first = 0x1002
            + 3 * ["int[]", "bool[]", "string[]"]
                .iter()
                .position(|n| *n == name)
                .unwrap() as u32;
        let mut fields = Vec::new();
        for (fname, ty, off) in [
            ("len", T_INT8, 0u16),
            ("cap", T_INT8, 8u16),
            ("data", T_64PVOID, 16u16),
        ] {
            u16le(&mut fields, LF_MEMBER);
            u16le(&mut fields, 3);
            u32le(&mut fields, ty);
            u16le(&mut fields, off);
            cstr(&mut fields, fname);
            while !fields.len().is_multiple_of(4) {
                let left = 4 - fields.len() % 4;
                fields.push(0xF0 + left as u8);
            }
        }
        type_record(&mut types, LF_FIELDLIST, &fields); // first
        let mut st = Vec::new();
        u16le(&mut st, 3);
        u16le(&mut st, 0);
        u32le(&mut st, first);
        u32le(&mut st, 0);
        u32le(&mut st, 0);
        u16le(&mut st, 24);
        cstr(&mut st, name);
        type_record(&mut types, LF_STRUCTURE, &st); // first + 1
        let mut p = Vec::new();
        u32le(&mut p, first + 1);
        u32le(&mut p, 0x0c | (8 << 13)); // CV_PTR_64, size 8
        type_record(&mut types, LF_POINTER, &p); // first + 2
    }
    for (k, s) in structs.iter().enumerate() {
        let first = 0x100B + 3 * k as u32;
        let (offs, size) = s.layout();
        let mut fields = Vec::new();
        for ((fname, ty), off) in s.fields.iter().zip(offs) {
            u16le(&mut fields, LF_MEMBER);
            u16le(&mut fields, 3);
            u32le(&mut fields, cv_type(*ty));
            u16le(&mut fields, off as u16);
            cstr(&mut fields, fname);
            while !fields.len().is_multiple_of(4) {
                let left = 4 - fields.len() % 4;
                fields.push(0xF0 + left as u8);
            }
        }
        type_record(&mut types, LF_FIELDLIST, &fields);
        let mut st = Vec::new();
        u16le(&mut st, s.fields.len() as u16);
        u16le(&mut st, 0);
        u32le(&mut st, first);
        u32le(&mut st, 0);
        u32le(&mut st, 0);
        u16le(&mut st, size.max(8) as u16);
        cstr(&mut st, &s.name);
        type_record(&mut types, LF_STRUCTURE, &st);
        let mut p = Vec::new();
        u32le(&mut p, first + 1);
        u32le(&mut p, 0x0c | (8 << 13));
        type_record(&mut types, LF_POINTER, &p);
    }

    // .debug$S
    let mut syms_sub = Vec::new();
    let mut p = Vec::new();
    u32le(&mut p, 0);
    let entry = src.files.first().map(|f| f.0.clone()).unwrap_or_default();
    cstr(&mut p, &entry.with_extension("obj").to_string_lossy());
    sym_record(&mut syms_sub, S_OBJNAME, &p);
    let mut p = Vec::new();
    u32le(&mut p, 0x00); // language C, no flags
    u16le(&mut p, machine);
    let ver: Vec<u16> = crate::VERSION
        .split(['.', '-'])
        .take(3)
        .map(|n| n.parse().unwrap_or(0))
        .collect();
    for _ in 0..2 {
        for k in 0..4 {
            u16le(&mut p, ver.get(k).copied().unwrap_or(0));
        }
    }
    cstr(&mut p, &format!("runxc {}", crate::VERSION));
    sym_record(&mut syms_sub, S_COMPILE3, &p);

    // Relocations inside the symbols / lines subsections: (offset in .debug$S, symbol, type).
    let mut relocs: Vec<(usize, SymbolId, object::pe::RelocationType)> = Vec::new();
    // The .debug$S data starts with the 4-byte signature and an 8-byte subsection header.
    let sym_base = 4 + 8;
    for (i, f) in funcs.iter().enumerate() {
        let mut p = Vec::new();
        u32le(&mut p, 0); // parent
        u32le(&mut p, 0); // end
        u32le(&mut p, 0); // next
        u32le(&mut p, f.size);
        let dbg_start = f.rows.get(1).map(|r| r.0).unwrap_or(0);
        u32le(&mut p, dbg_start);
        u32le(&mut p, f.size);
        u32le(&mut p, 0); // function type: none
        let off_pos = p.len();
        u32le(&mut p, 0); // offset (SECREL)
        u16le(&mut p, 0); // segment (SECTION)
        p.push(0); // flags
        cstr(&mut p, &f.name);
        let rec_start = syms_sub.len() + 4; // after reclen + kind
        relocs.push((sym_base + rec_start + off_pos, syms[i], secrel));
        relocs.push((sym_base + rec_start + off_pos + 4, syms[i], section));
        sym_record(&mut syms_sub, S_GPROC32, &p);

        let mut p = Vec::new();
        u32le(&mut p, 0); // frame size (unknown; locals use S_REGREL32)
        u32le(&mut p, 0);
        u32le(&mut p, 0);
        u32le(&mut p, 0);
        u32le(&mut p, 0);
        u16le(&mut p, 0);
        // Local and parameter base pointer: the frame pointer (encoded as 2).
        u32le(&mut p, (2 << 14) | (2 << 16));
        sym_record(&mut syms_sub, S_FRAMEPROC, &p);

        for v in &f.vars {
            let mut p = Vec::new();
            u32le(&mut p, v.fp_offset as u32);
            u32le(&mut p, cv_type(v.ty));
            u16le(&mut p, fp_reg);
            cstr(&mut p, &v.name);
            sym_record(&mut syms_sub, S_REGREL32, &p);
        }
        sym_record(&mut syms_sub, S_END, &[]);
    }

    for (k, g) in globals.iter().enumerate() {
        let mut p = Vec::new();
        u32le(&mut p, cv_type(g.ty));
        let off_pos = p.len();
        u32le(&mut p, 0); // offset (SECREL)
        u16le(&mut p, 0); // segment (SECTION)
        cstr(&mut p, &g.name);
        let rec_start = syms_sub.len() + 4;
        let sym = syms[funcs.len() + k];
        relocs.push((sym_base + rec_start + off_pos, sym, secrel));
        relocs.push((sym_base + rec_start + off_pos + 4, sym, section));
        sym_record(&mut syms_sub, S_GDATA32, &p);
    }

    let mut data = Vec::new();
    u32le(&mut data, CV_SIGNATURE_C13);
    subsection(&mut data, DEBUG_S_SYMBOLS, &syms_sub);

    for (i, f) in funcs.iter().enumerate() {
        let mut l = Vec::new();
        let header = data.len() + 8;
        relocs.push((header, syms[i], secrel));
        relocs.push((header + 4, syms[i], section));
        u32le(&mut l, 0); // offset (SECREL)
        u16le(&mut l, 0); // segment (SECTION)
        u16le(&mut l, 0); // flags: no columns
        u32le(&mut l, f.size);
        // One block per run of rows in the same file; the file id is the offset of
        // the file's entry in the checksum subsection (each entry is 40 bytes).
        let mut k = 0;
        while k < f.rows.len() {
            let file = f.rows[k].1;
            let n = f.rows[k..].iter().take_while(|r| r.1 == file).count();
            u32le(
                &mut l,
                40 * file.min(src.files.len().saturating_sub(1) as u32),
            );
            u32le(&mut l, n as u32);
            u32le(&mut l, 12 + 8 * n as u32);
            for (off, _file, line) in &f.rows[k..k + n] {
                u32le(&mut l, *off);
                u32le(&mut l, (line & 0x00ff_ffff) | 0x8000_0000);
            }
            k += n;
        }
        subsection(&mut data, DEBUG_S_LINES, &l);
    }

    let mut ck = Vec::new();
    let mut strtab = vec![0u8];
    for (path, text) in &src.files {
        u32le(&mut ck, strtab.len() as u32); // file name: offset in the string table
        ck.push(32);
        ck.push(3); // SHA-256
        ck.extend_from_slice(&sha2::Sha256::digest(text));
        while ck.len() % 4 != 0 {
            ck.push(0); // 4 + 2 + 32 + 2 = 40 bytes per entry
        }
        cstr(&mut strtab, &path.to_string_lossy());
    }
    subsection(&mut data, DEBUG_S_FILECHKSMS, &ck);
    subsection(&mut data, DEBUG_S_STRINGTABLE, &strtab);

    let s_sec: SectionId = obj.add_section(Vec::new(), b".debug$S".to_vec(), SectionKind::Debug);
    obj.set_section_data(s_sec, data, 4);
    for (offset, symbol, typ) in relocs {
        obj.add_relocation(
            s_sec,
            object::write::Relocation {
                offset: offset as u64,
                symbol,
                addend: 0,
                flags: RelocationFlags::Coff { typ },
            },
        )
        .map_err(|e| format!("failed to add a CodeView relocation: {e}"))?;
    }
    let t_sec = obj.add_section(Vec::new(), b".debug$T".to_vec(), SectionKind::Debug);
    obj.set_section_data(t_sec, types, 4);
    Ok(())
}
