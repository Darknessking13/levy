//! C header generation for exported Levy functions and public/extern types
//! (`levyc --header out.h`). The header is self-contained C11 and uses the
//! public Levy type names; generated C internally uses layout-identical names.

use levy_ir::IrProgram;
use levy_sema::types::{
    CheckedProgram, DefKind, EnumInfo, FnInfo, IntTy, ParamInfo, Ty, VariantKindInfo,
};
use std::collections::HashSet;

pub fn generate_header(checked: &CheckedProgram, ir: &IrProgram) -> String {
    let h = Header {
        checked,
        ir,
    };
    h.render()
}

struct Header<'a> {
    checked: &'a CheckedProgram,
    ir: &'a IrProgram,
}

fn prim_c(t: &Ty) -> Option<&'static str> {
    Some(match t.strip_refined() {
        Ty::Unit | Ty::Never => "void",
        Ty::Bool => "bool",
        Ty::Int(IntTy::I8) => "int8_t",
        Ty::Int(IntTy::I16) => "int16_t",
        Ty::Int(IntTy::I32) => "int32_t",
        Ty::Int(IntTy::I64) => "int64_t",
        Ty::Int(IntTy::Isize) => "intptr_t",
        Ty::Int(IntTy::U8) => "uint8_t",
        Ty::Int(IntTy::U16) => "uint16_t",
        Ty::Int(IntTy::U32) => "uint32_t",
        Ty::Int(IntTy::U64) => "uint64_t",
        Ty::Int(IntTy::Usize) => "uintptr_t",
        Ty::Float(levy_sema::types::FloatTy::F32) => "float",
        Ty::Float(levy_sema::types::FloatTy::F64) => "double",
        Ty::CPtr => "void *",
        _ => return None,
    })
}

impl<'a> Header<'a> {
    fn struct_name(&self, def: levy_sema::types::DefId) -> String {
        match &self.checked.def(def).kind {
            DefKind::Struct(s) => s.name.clone(),
            _ => format!("LevyType{}", def.0),
        }
    }

    fn enum_name(&self, def: levy_sema::types::DefId) -> String {
        match &self.checked.def(def).kind {
            DefKind::Enum(e) => e.name.clone(),
            _ => format!("LevyEnum{}", def.0),
        }
    }

    fn type_ident(&self, ty: &Ty) -> String {
        match ty.strip_refined() {
            Ty::Unit | Ty::Never => "void".to_string(),
            Ty::Bool => "bool".to_string(),
            Ty::Int(i) => i.name().to_string(),
            Ty::Float(levy_sema::types::FloatTy::F32) => "f32".to_string(),
            Ty::Float(levy_sema::types::FloatTy::F64) => "f64".to_string(),
            Ty::CPtr => "cptr".to_string(),
            Ty::Slice { .. } => "slice".to_string(),
            Ty::Ref { .. } => "ref".to_string(),
            Ty::Array { elem, len } => {
                format!("arr_{}_{}", self.type_ident(elem), len.as_i64().unwrap_or(0).max(0))
            }
            Ty::Struct { def, .. } => levy_ir::sanitize(&self.struct_name(*def)),
            Ty::Enum { def, .. } => levy_ir::sanitize(&self.enum_name(*def)),
            _ => "agg".to_string(),
        }
    }

    fn array_wrapper_name(&self, ty: &Ty) -> String {
        match ty.strip_refined() {
            Ty::Array { elem, len } => format!(
                "levy_array_{}_{}",
                self.type_ident(elem),
                len.as_i64().unwrap_or(0).max(0)
            ),
            _ => self.type_ident(ty),
        }
    }

    fn c_type(&self, ty: &Ty) -> String {
        if let Some(p) = prim_c(ty) {
            return p.to_string();
        }
        match ty.strip_refined() {
            Ty::Ref { is_const, inner } => {
                let q = if *is_const { "const " } else { "" };
                format!("{}{} *", q, self.c_type(inner))
            }
            Ty::Slice { .. } => "levy_slice".to_string(),
            Ty::Array { .. } => self.array_wrapper_name(ty),
            Ty::Struct { def, .. } => {
                let _ = def;
                self.struct_name(*def)
            }
            Ty::Enum { def, .. } => self.enum_name(*def),
            _ => "void *".to_string(),
        }
    }

    fn field_decl(&self, ty: &Ty, name: &str) -> String {
        if let Ty::Array { .. } = ty.strip_refined() {
            let mut dims = Vec::new();
            let mut base = ty;
            while let Ty::Array { elem, len } = base.strip_refined() {
                dims.push(len.as_i64().unwrap_or(0).max(0));
                base = elem;
            }
            let base_c = self.c_type(base);
            let suffix: String = dims.iter().map(|d| format!("[{}]", d)).collect();
            return format!("{} {}{}", base_c, name, suffix);
        }
        if matches!(ty.strip_refined(), Ty::Slice { .. }) {
            return format!("levy_slice {}", name);
        }
        format!("{} {}", self.c_type(ty), name)
    }

    fn is_unit_enum(e: &EnumInfo) -> bool {
        e.variants.iter().all(|v| matches!(v.kind, VariantKindInfo::Unit))
    }

    fn collected_structs(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let n = self.checked.source_def_count.min(self.checked.defs.len());
        for i in 0..n {
            let def = &self.checked.defs[i];
            if !def.generics.is_empty() {
                continue;
            }
            if let DefKind::Struct(s) = &def.kind {
                if s.is_extern || def.is_pub {
                    out.push(i);
                }
            }
        }
        out
    }

    fn collected_enums(&self) -> Vec<usize> {
        let mut out = Vec::new();
        let n = self.checked.source_def_count.min(self.checked.defs.len());
        for i in 0..n {
            let def = &self.checked.defs[i];
            if !def.generics.is_empty() {
                continue;
            }
            if let DefKind::Enum(_) = &def.kind {
                if def.is_pub {
                    out.push(i);
                }
            }
        }
        out
    }

    fn collected_exports(&self) -> Vec<(String, FnInfo)> {
        let mut out = Vec::new();
        let n = self.checked.source_def_count.min(self.checked.defs.len());
        for i in 0..n {
            let def = &self.checked.defs[i];
            if let DefKind::Fn(f) = &def.kind {
                if f.linkage.is_export() {
                    let sym = f.linkage.symbol(&f.name).to_string();
                    out.push((sym, f.clone()));
                }
            }
        }
        out
    }

    fn collect_arrays(&self, ty: &Ty, seen: &mut Vec<String>, order: &mut Vec<(String, Ty, u64)>) {
        let key = self.type_ident(ty);
        match ty.strip_refined() {
            Ty::Array { elem, len } => {
                let name = self.array_wrapper_name(ty);
                if order.iter().any(|(n, _, _)| *n == name) {
                    return;
                }
                self.collect_arrays(elem, seen, order);
                if seen.contains(&key) {
                    return;
                }
                seen.push(key);
                order.push((name, (*elem.clone()), len.as_i64().unwrap_or(0).max(0) as u64));
            }
            Ty::Slice { inner, .. } | Ty::Ref { inner, .. } => {
                self.collect_arrays(inner, seen, order);
            }
            Ty::Struct { def, .. } => {
                let name = self.struct_name(*def).clone();
                if seen.contains(&name) {
                    return;
                }
                seen.push(name);
                if let DefKind::Struct(s) = &self.checked.def(*def).kind {
                    for f in &s.fields {
                        self.collect_arrays(&f.ty, seen, order);
                    }
                }
            }
            _ => {}
        }
    }

    fn all_array_typedefs(&self) -> Vec<(String, Ty, u64)> {
        let mut seen = Vec::new();
        let mut order = Vec::new();
        let mut roots = Vec::new();
        let n = self.checked.source_def_count.min(self.checked.defs.len());
        for i in 0..n {
            if let DefKind::Fn(f) = &self.checked.defs[i].kind {
                if f.linkage.is_ffi() {
                    for p in &f.params {
                        roots.push(p.ty.clone());
                    }
                    roots.push(f.ret.clone());
                }
            }
        }
        for i in self.collected_structs() {
            if let DefKind::Struct(s) = &self.checked.defs[i].kind {
                if s.is_extern {
                    for f in &s.fields {
                        roots.push(f.ty.clone());
                    }
                }
            }
        }
        for t in roots {
            self.collect_arrays(&t, &mut seen, &mut order);
        }
        order
    }

    fn packed_size(&self, ty: &Ty, depth: usize) -> u64 {
        if depth > 32 {
            return 0;
        }
        if let Some(p) = prim_c(ty) {
            return match p {
                "void" => 0,
                "bool" | "int8_t" | "uint8_t" => 1,
                "int16_t" | "uint16_t" => 2,
                "int32_t" | "uint32_t" | "float" => 4,
                _ => 8,
            };
        }
        match ty.strip_refined() {
            Ty::Slice { .. } => 16,
            Ty::Array { elem, len } => {
                self.packed_size(elem, depth + 1) * len.as_i64().unwrap_or(0).max(0) as u64
            }
            Ty::Struct { def, .. } => match &self.checked.def(*def).kind {
                DefKind::Struct(s) if s.is_extern => {
                    if let Some(a) = self.ir.aggregates.iter().find(|a| {
                        matches!(&a.kind, levy_ir::IrAggKind::Struct { def_id, is_extern: true, .. } if *def_id == def.0)
                    }) {
                        a.size
                    } else {
                        s.fields.iter().map(|f| self.packed_size(&f.ty, depth + 1)).sum()
                    }
                }
                DefKind::Struct(s) => {
                    s.fields.iter().map(|f| self.packed_size(&f.ty, depth + 1)).sum()
                }
                _ => 0,
            },
            Ty::Enum { def, .. } => match &self.checked.def(*def).kind {
                DefKind::Enum(e) => self.enum_size(e, depth + 1),
                _ => 0,
            },
            Ty::Tuple(ts) => ts.iter().map(|t| self.packed_size(t, depth + 1)).sum(),
            Ty::Optional(inner) => 8 + self.packed_size(inner, depth + 1),
            Ty::ErrorUnion(ok, err) => {
                8 + self
                    .packed_size(ok, depth + 1)
                    .max(self.packed_size(err, depth + 1))
            }
            Ty::Ref { .. } | Ty::CPtr | Ty::Fn { .. } => 8,
            _ => 0,
        }
    }

    fn enum_size(&self, e: &EnumInfo, depth: usize) -> u64 {
        let tag = if e.variants.len() <= 256 { 1 } else { 2 };
        let mut max_payload = 0u64;
        for v in &e.variants {
            let p = match &v.kind {
                VariantKindInfo::Unit => 0,
                VariantKindInfo::Tuple(ts) => {
                    ts.iter().map(|t| self.packed_size(t, depth + 1)).sum()
                }
                VariantKindInfo::Struct(fs) => {
                    fs.iter().map(|f| self.packed_size(&f.ty, depth + 1)).sum()
                }
            };
            max_payload = max_payload.max(p);
        }
        (tag + max_payload).max(1)
    }

    fn ir_struct_size(&self, def_id: u32) -> Option<u64> {
        self.ir.aggregates.iter().find_map(|a| match &a.kind {
            levy_ir::IrAggKind::Struct { def_id: d, .. } if *d == def_id => Some(a.size),
            _ => None,
        })
    }

    fn ir_enum_size(&self, def_id: u32) -> Option<u64> {
        self.ir.aggregates.iter().find_map(|a| match &a.kind {
            levy_ir::IrAggKind::Enum { def_id: d, .. } if *d == def_id => Some(a.size),
            _ => None,
        })
    }

    fn write_struct_def(&self, idx: usize, out: &mut String) {
        let def = &self.checked.defs[idx];
        let DefKind::Struct(s) = &def.kind else { return };
        if s.is_extern {
            out.push_str(&format!("struct {} {{\n", s.name));
            if s.fields.is_empty() {
                out.push_str("    unsigned char _empty;\n");
            }
            for f in &s.fields {
                out.push_str(&format!("    {};\n", self.field_decl(&f.ty, &f.name)));
            }
            out.push_str("};\n");
        } else {
            let size = self.ir_struct_size(idx as u32).unwrap_or_else(|| {
                self.packed_size(
                    &Ty::Struct {
                        def: levy_sema::types::DefId(idx as u32),
                        args: Vec::new(),
                    },
                    0,
                )
            }).max(1);
            out.push_str(&format!(
                "struct {} {{ unsigned char _b[{}]; }};\n",
                s.name, size
            ));
        }
    }

    fn write_enum_def(&self, idx: usize, e: &EnumInfo, out: &mut String) {
        if Self::is_unit_enum(e) {
            out.push_str(&format!("enum {} {{\n", e.name));
            for (i, v) in e.variants.iter().enumerate() {
                out.push_str(&format!("    {}_{} = {}{}\n", e.name, v.name, i, if i + 1 == e.variants.len() { "" } else { "," }));
            }
            out.push_str("};\n");
        } else {
            out.push_str(&format!("enum {}_Tag {{\n", e.name));
            for (i, v) in e.variants.iter().enumerate() {
                out.push_str(&format!("    {}_{} = {}{}\n", e.name, v.name, i, if i + 1 == e.variants.len() { "" } else { "," }));
            }
            out.push_str("};\n");
            let size = self.ir_enum_size(idx as u32).unwrap_or_else(|| self.enum_size(e, 0)).max(1);
            out.push_str(&format!(
                "struct {} {{ unsigned char _b[{}]; }};\n",
                e.name, size
            ));
        }
    }

    fn render(&self) -> String {
        let mut out = String::new();
        out.push_str("/* Generated by levyc --header. Do not edit by hand. */\n");
        out.push_str("#ifndef LEVY_GENERATED_FFI_H\n#define LEVY_GENERATED_FFI_H\n\n");
        out.push_str("#include <stdint.h>\n#include <stdbool.h>\n#include <stddef.h>\n\n");
        out.push_str("#ifndef LEVY_RT_H\n#ifndef LEVY_FFI_SLICE_DEFINED\n#define LEVY_FFI_SLICE_DEFINED\n");
        out.push_str("typedef struct { void *data; int64_t len; } levy_slice;\n#endif\n#endif\n\n");
        out.push_str("#ifdef __cplusplus\nextern \"C\" {\n#endif\n\n");
        out.push_str("void levy_init(int argc, char **argv);\nvoid levy_exit(void);\n\n");

        let structs = self.collected_structs();
        let enums = self.collected_enums();
        // Forward declarations so pointers/refs between types work.
        let mut emitted_fwd: HashSet<String> = HashSet::new();
        for &i in &structs {
            if let DefKind::Struct(s) = &self.checked.defs[i].kind {
                if emitted_fwd.insert(s.name.clone()) {
                    out.push_str(&format!("typedef struct {} {};\n", s.name, s.name));
                }
            }
        }
        for &i in &enums {
            if let DefKind::Enum(e) = &self.checked.defs[i].kind {
                if Self::is_unit_enum(e) {
                    if emitted_fwd.insert(e.name.clone()) {
                        out.push_str(&format!("typedef enum {} {};\n", e.name, e.name));
                    }
                } else if emitted_fwd.insert(e.name.clone()) {
                    out.push_str(&format!("typedef struct {} {};\n", e.name, e.name));
                }
            }
        }
        out.push('\n');

        // Extern structs first (topologically by by-value field dependency),
        // then normal public structs as packed byte layouts.
        let mut done: HashSet<usize> = HashSet::new();
        fn emit_dep(h: &Header, idx: usize, structs: &[usize], done: &mut HashSet<usize>, out: &mut String) {
            if done.contains(&idx) {
                return;
            }
            let DefKind::Struct(s) = &h.checked.defs[idx].kind else { return };
            for f in &s.fields {
                if let Ty::Struct { def, .. } = f.ty.strip_refined() {
                    if let Some(&j) = structs.iter().find(|&&j| j as u32 == def.0) {
                        emit_dep(h, j, structs, done, out);
                    }
                }
            }
            done.insert(idx);
            h.write_struct_def(idx, out);
        }
        for &i in &structs {
            if let DefKind::Struct(s) = &self.checked.defs[i].kind {
                if s.is_extern {
                    emit_dep(self, i, &structs, &mut done, &mut out);
                }
            }
        }
        for &i in &structs {
            if !done.contains(&i) {
                done.insert(i);
                self.write_struct_def(i, &mut out);
            }
        }
        for &i in &enums {
            if let DefKind::Enum(e) = &self.checked.defs[i].kind {
                self.write_enum_def(i, e, &mut out);
            }
        }
        out.push('\n');

        // Fixed-array wrapper structs (for by-value returns and pointers).
        let arrays = self.all_array_typedefs();
        let has_arrays = !arrays.is_empty();
        for (name, elem, len) in arrays {
            let base_c = if matches!(elem.strip_refined(), Ty::Array { .. }) {
                self.array_wrapper_name(&elem)
            } else {
                self.c_type(&elem)
            };
            out.push_str(&format!(
                "typedef struct {{ {} data[{}]; }} {};\n",
                base_c, len, name
            ));
        }
        if has_arrays {
            out.push('\n');
        }

        for (symbol, f) in self.collected_exports() {
            out.push_str(&self.export_prototype(&symbol, &f));
            out.push('\n');
        }
        out.push_str("#ifdef __cplusplus\n}\n#endif\n\n#endif /* LEVY_GENERATED_FFI_H */\n");
        out
    }

    fn export_prototype(&self, symbol: &str, f: &FnInfo) -> String {
        let ret = self.export_ret_type(&f.ret);
        let mut parts = Vec::new();
        let mut slice_no = 0usize;
        let mut used = HashSet::new();
        let pick = |base: String, used: &mut HashSet<String>| -> String {
            let mut n = base.clone();
            let mut k = 1usize;
            while !used.insert(n.clone()) {
                n = format!("{}_{}", base, k);
                k += 1;
            }
            n
        };
        for p in &f.params {
            self.export_param(p, &mut parts, &mut slice_no, &mut used, &pick);
        }
        let plist = if parts.is_empty() { "void".to_string() } else { parts.join(", ") };
        format!("{} {}({});", ret, symbol, plist)
    }

    fn export_ret_type(&self, ty: &Ty) -> String {
        if let Some(p) = prim_c(ty) {
            return p.to_string();
        }
        match ty.strip_refined() {
            Ty::Slice { .. } => "levy_slice".to_string(),
            Ty::Array { .. } => self.array_wrapper_name(ty),
            Ty::Ref { .. } => self.c_type(ty),
            _ => self.c_type(ty),
        }
    }

    fn export_param(
        &self,
        p: &ParamInfo,
        parts: &mut Vec<String>,
        slice_no: &mut usize,
        used: &mut HashSet<String>,
        pick: &dyn Fn(String, &mut HashSet<String>) -> String,
    ) {
        match p.ty.strip_refined() {
            Ty::Slice { is_const, inner } => {
                let q = if *is_const { "const " } else { "" };
                let (d, l) = if *slice_no == 0 {
                    ("data".to_string(), "len".to_string())
                } else {
                    (format!("data_{}", slice_no), format!("len_{}", slice_no))
                };
                *slice_no += 1;
                let d = pick(d, used);
                let l = pick(l, used);
                parts.push(format!("{}{} *{}", q, self.c_type(inner), d));
                parts.push(format!("int64_t {}", l));
            }
            Ty::Array { elem, .. } => {
                let name = pick(p.name.clone(), used);
                parts.push(format!("const {} *{}", self.c_type(elem), name));
            }
            _ => {
                let name = pick(p.name.clone(), used);
                let cty = if let Ty::Ref { .. } = p.ty.strip_refined() {
                    self.c_type(&p.ty)
                } else {
                    self.c_type(&p.ty)
                };
                parts.push(format!("{} {}", cty, name));
            }
        }
    }
}
