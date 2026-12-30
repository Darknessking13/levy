//! C ABI / FFI lowering helpers for `extern fn`, `extern "lib"` blocks, and
//! `export fn`. Shared by generated-C prototypes, wrappers, and calls.

use super::*;
use levy_ir::{IrAggKind, IrFunction, IrType};

#[derive(Clone)]
pub(super) enum FfiParamKind {
    Value,
    Slice { elem: IrType },
    ArrayPtr { elem: IrType },
}

#[derive(Clone)]
pub(super) struct FfiParamDecl {
    pub kind: FfiParamKind,
    pub ty: IrType,
    pub names: Vec<String>,
    pub c_types: Vec<String>,
}

impl<'a> Gen<'a> {
    pub(super) fn ffi_array_info(&self, t: IrType) -> Option<(IrType, u64)> {
        let IrType::Agg(i) = t else { return None };
        match self.prog.aggregates.get(i as usize)?.kind.clone() {
            IrAggKind::Array { elem, len, .. } => Some((elem, len)),
            _ => None,
        }
    }

    pub(super) fn ffi_slice_info(&self, t: IrType) -> Option<IrType> {
        if t == IrType::SliceU8 {
            return Some(IrType::U8);
        }
        let IrType::Agg(i) = t else { return None };
        match self.prog.aggregates.get(i as usize)?.kind.clone() {
            IrAggKind::Slice { elem, .. } => Some(elem),
            _ => None,
        }
    }

    fn ffi_type_ident(&self, t: IrType) -> String {
        match t {
            IrType::Unit => "unit".to_string(),
            IrType::Bool => "bool".to_string(),
            IrType::I8 => "i8".to_string(),
            IrType::I16 => "i16".to_string(),
            IrType::I32 => "i32".to_string(),
            IrType::I64 => "i64".to_string(),
            IrType::Isize => "isize".to_string(),
            IrType::U8 => "u8".to_string(),
            IrType::U16 => "u16".to_string(),
            IrType::U32 => "u32".to_string(),
            IrType::U64 => "u64".to_string(),
            IrType::Usize => "usize".to_string(),
            IrType::F32 => "f32".to_string(),
            IrType::F64 => "f64".to_string(),
            IrType::CPtr => "cptr".to_string(),
            IrType::SliceU8 => "slice".to_string(),
            IrType::Never => "never".to_string(),
            IrType::Ref(_) => "ref".to_string(),
            IrType::Queue(_) => "queue".to_string(),
            IrType::Sender(_) => "sender".to_string(),
            IrType::Receiver(_) => "receiver".to_string(),
            IrType::Thread => "thread".to_string(),
            IrType::Agg(i) => match &self.prog.aggregates.get(i as usize).map(|a| &a.kind) {
                Some(IrAggKind::Struct { name, .. }) => levy_ir::sanitize(name),
                Some(IrAggKind::Array { elem, len, .. }) => {
                    format!("arr_{}_{}", self.ffi_type_ident(*elem), len)
                }
                Some(IrAggKind::Slice { .. }) => "slice".to_string(),
                _ => format!("agg_{}", i),
            },
        }
    }

    pub(super) fn ffi_array_type_name(&self, t: IrType) -> String {
        match self.ffi_array_info(t) {
            Some((elem, len)) => format!("levy_array_{}_{}", self.ffi_type_ident(elem), len),
            None => self.ffi_type_ident(t),
        }
    }

    /// C ABI type used for a by-value FFI value (slice descriptors become
    /// `levy_slice`, fixed arrays use their generated wrapper struct).
    pub(super) fn ffi_value_c_type(&self, t: IrType) -> String {
        if self.ffi_slice_info(t).is_some() {
            return "levy_slice".to_string();
        }
        if self.ffi_array_info(t).is_some() {
            return self.ffi_array_type_name(t);
        }
        self.c_type(t)
    }

    pub(super) fn ffi_ret_c_type(&self, t: IrType) -> String {
        self.ffi_value_c_type(t)
    }

    /// C struct field declarator for an `extern struct` field. Fixed arrays
    /// become actual C arrays so natural layout matches the C header; slices
    /// become `levy_slice`.
    pub(super) fn ffi_struct_field_decl(&self, ty: IrType, name: &str) -> String {
        if let Some((first_elem, first_len)) = self.ffi_array_info(ty) {
            let mut dims = vec![first_len];
            let mut base = first_elem;
            while let Some((elem, len)) = self.ffi_array_info(base) {
                dims.push(len);
                base = elem;
            }
            let base_c = if self.ffi_slice_info(base).is_some() {
                "levy_slice".to_string()
            } else {
                self.c_type(base)
            };
            let suffix: String = dims.iter().map(|d| format!("[{}]", d)).collect();
            return format!("{} {}{}", base_c, name, suffix);
        }
        if self.ffi_slice_info(ty).is_some() {
            return format!("levy_slice {}", name);
        }
        format!("{} {}", self.c_type(ty), name)
    }

    fn ffi_params_for_types(&self, tys: &[IrType]) -> Vec<FfiParamDecl> {
        let mut out = Vec::new();
        let mut slice_no = 0usize;
        for (i, &ty) in tys.iter().enumerate() {
            if let Some(elem) = self.ffi_slice_info(ty) {
                let (dname, lname) = if slice_no == 0 {
                    ("data".to_string(), "len".to_string())
                } else {
                    (format!("data_{}", slice_no), format!("len_{}", slice_no))
                };
                slice_no += 1;
                let elem_c = self.ffi_value_c_type(elem);
                out.push(FfiParamDecl {
                    kind: FfiParamKind::Slice { elem },
                    ty,
                    names: vec![dname, lname],
                    c_types: vec![format!("const {} *", elem_c), "int64_t".to_string()],
                });
            } else if let Some((elem, _len)) = self.ffi_array_info(ty) {
                let elem_c = self.ffi_value_c_type(elem);
                out.push(FfiParamDecl {
                    kind: FfiParamKind::ArrayPtr { elem },
                    ty,
                    names: vec![format!("p{}", i)],
                    c_types: vec![format!("const {} *", elem_c)],
                });
            } else {
                out.push(FfiParamDecl {
                    kind: FfiParamKind::Value,
                    ty,
                    names: vec![format!("p{}", i)],
                    c_types: vec![self.ffi_value_c_type(ty)],
                });
            }
        }
        out
    }

    pub(super) fn ffi_params(&self, f: &IrFunction) -> Vec<FfiParamDecl> {
        let tys: Vec<IrType> = f.params.iter().map(|p| p.ty).collect();
        self.ffi_params_for_types(&tys)
    }

    fn ffi_param_list_str(&self, params: &[FfiParamDecl]) -> String {
        let mut parts = Vec::new();
        for p in params {
            for (ct, name) in p.c_types.iter().zip(p.names.iter()) {
                parts.push(format!("{} {}", ct, name));
            }
        }
        if parts.is_empty() {
            "void".to_string()
        } else {
            parts.join(", ")
        }
    }

    pub(super) fn emit_extern_prototype(&mut self, f: &IrFunction) {
        let Some(symbol) = f.linkage.symbol() else { return };
        let ret = self.ffi_ret_c_type(f.ret);
        let params = self.ffi_params(f);
        let plist = self.ffi_param_list_str(&params);
        self.out.push_str(&format!("extern {} {}({});\n", ret, symbol, plist));
    }

    fn collect_ffi_array_ty(&self, t: IrType, seen: &mut Vec<IrType>, order: &mut Vec<IrType>) {
        if seen.contains(&t) {
            return;
        }
        if let Some((elem, _)) = self.ffi_array_info(t) {
            self.collect_ffi_array_ty(elem, seen, order);
            seen.push(t);
            order.push(t);
            return;
        }
        if let Some(elem) = self.ffi_slice_info(t) {
            self.collect_ffi_array_ty(elem, seen, order);
            return;
        }
        if let IrType::Ref(i) = t {
            if let Some(r) = self.prog.refs.get(i as usize) {
                self.collect_ffi_array_ty(r.inner, seen, order);
            }
        }
    }

    pub(super) fn ffi_array_typedefs(&self) -> String {
        let mut seen = Vec::new();
        let mut order = Vec::new();
        for f in &self.prog.functions {
            if !f.linkage.is_extern() && !f.linkage.is_export() {
                continue;
            }
            self.collect_ffi_array_ty(f.ret, &mut seen, &mut order);
            for p in &f.params {
                self.collect_ffi_array_ty(p.ty, &mut seen, &mut order);
            }
        }
        if order.is_empty() {
            return String::new();
        }
        let mut s = String::new();
        for ty in order {
            let Some((elem, len)) = self.ffi_array_info(ty) else { continue };
            let name = self.ffi_array_type_name(ty);
            let elem_c = if self.ffi_slice_info(elem).is_some() {
                "levy_slice".to_string()
            } else if self.ffi_array_info(elem).is_some() {
                self.ffi_array_type_name(elem)
            } else {
                self.c_type(elem)
            };
            s.push_str(&format!(
                "typedef struct {{ {} data[{}]; }} {};\n",
                elem_c, len, name
            ));
        }
        s.push('\n');
        s
    }

    pub(super) fn emit_extern_call(
        &mut self,
        param_tys: &[IrType],
        symbol: &str,
        ret_ty: IrType,
        args: &[IrExpr],
        depth: usize,
        pre: &mut Vec<String>,
    ) -> String {
        let specs = self.ffi_params_for_types(param_tys);
        let mut call_args: Vec<String> = Vec::new();
        for (idx, spec) in specs.iter().enumerate() {
            let Some(arg) = args.get(idx) else { continue };
            match &spec.kind {
                FfiParamKind::Value => {
                    let av = self.emit_expr(arg, depth);
                    pre.extend(av.pre);
                    if av.ty == IrType::Unit || av.ty == IrType::Never {
                        if !av.code.is_empty() {
                            pre.push(Self::line(depth, &format!("(void)({});", av.code)));
                        }
                        continue;
                    }
                    let cty = self.ffi_value_c_type(av.ty);
                    let tmp = self.tmp_name("arg");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", cty, tmp, av.code),
                    ));
                    pre.push(Self::line(depth, &format!("(void){};", tmp)));
                    call_args.push(tmp);
                }
                FfiParamKind::Slice { elem } => {
                    let av = self.emit_expr(arg, depth);
                    pre.extend(av.pre);
                    let elem_c = self.ffi_value_c_type(*elem);
                    let dp = self.tmp_name("ffi_data");
                    let lp = self.tmp_name("ffi_len");
                    if av.ty == IrType::SliceU8 || (av.ty == ret_ty && ret_ty == IrType::SliceU8) {
                        let st = self.tmp_name("ffi_sl");
                        pre.push(Self::line(
                            depth,
                            &format!("levy_slice {} = ({});", st, av.code),
                        ));
                        pre.push(Self::line(
                            depth,
                            &format!("void *{} = (void *){}.data; const int64_t {} = {}.len;", dp, st, lp, st),
                        ));
                    } else if self.ffi_slice_info(av.ty).is_some() {
                        let cty = self.c_type(av.ty);
                        let sv = self.tmp_name("ffi_sl");
                        pre.push(Self::line(
                            depth,
                            &format!("{} {} = ({});", cty, sv, av.code),
                        ));
                        pre.push(Self::line(
                            depth,
                            &format!(
                                "void *{} = NULL; int64_t {} = 0; memcpy(&{}, (const unsigned char *)&{} + 0, sizeof {}); memcpy(&{}, (const unsigned char *)&{} + 8, sizeof {});",
                                dp, lp, dp, sv, dp, lp, sv, lp
                            ),
                        ));
                    } else {
                        // Coerced array/string argument whose IR type is the target slice.
                        let sv = self.tmp_name("ffi_sl");
                        pre.push(Self::line(
                            depth,
                            &format!("levy_slice {} = ({});", sv, av.code),
                        ));
                        pre.push(Self::line(
                            depth,
                            &format!("void *{} = (void *){}.data; const int64_t {} = {}.len;", dp, sv, lp, sv),
                        ));
                    }
                    call_args.push(format!("(const {} *)({})", elem_c, dp));
                    call_args.push(lp);
                }
                FfiParamKind::ArrayPtr { elem, .. } => {
                    let av = self.emit_expr(arg, depth);
                    pre.extend(av.pre);
                    let cty = self.c_type(av.ty);
                    let at = self.tmp_name("ffi_arr");
                    let buf = self.tmp_name("ffi_buf");
                    pre.push(Self::line(
                        depth,
                        &format!("{} {} = ({});", cty, at, av.code),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!("_Alignas(16) unsigned char {}[sizeof {}];", buf, at),
                    ));
                    pre.push(Self::line(
                        depth,
                        &format!("memcpy({}, &{}, sizeof {});", buf, at, at),
                    ));
                    let elem_c = self.ffi_value_c_type(*elem);
                    call_args.push(format!("(const {} *)(const void *){}", elem_c, buf));
                }
            }
        }
        let call = format!("{}({})", symbol, call_args.join(", "));
        if ret_ty == IrType::Unit || ret_ty == IrType::Never {
            pre.push(Self::line(depth, &format!("{};", call)));
            return String::new();
        }
        if self.ffi_slice_info(ret_ty).is_some() {
            let raw = self.tmp_name("ffi_raw_slice");
            pre.push(Self::line(
                depth,
                &format!("levy_slice {} = {};", raw, call),
            ));
            if ret_ty == IrType::SliceU8 {
                return raw;
            }
            let cty = self.c_type(ret_ty);
            let out = self.tmp_name("ffi_slice_ret");
            pre.push(Self::line(depth, &format!("{} {};", cty, out)));
            pre.push(Self::line(
                depth,
                &format!("memcpy(&{}, &{}, sizeof {});", out, raw, out),
            ));
            return out;
        }
        if self.ffi_array_info(ret_ty).is_some() {
            let ret_c = self.ffi_array_type_name(ret_ty);
            let raw = self.tmp_name("ffi_raw_arr");
            pre.push(Self::line(
                depth,
                &format!("{} {} = {};", ret_c, raw, call),
            ));
            let cty = self.c_type(ret_ty);
            let out = self.tmp_name("ffi_arr_ret");
            pre.push(Self::line(depth, &format!("{} {};", cty, out)));
            pre.push(Self::line(
                depth,
                &format!("memcpy(&{}, &{}, sizeof {});", out, raw, out),
            ));
            return out;
        }
        let cty = self.ffi_value_c_type(ret_ty);
        let out = self.tmp_name("ffi_ret");
        pre.push(Self::line(
            depth,
            &format!("{} {} = {};", cty, out, call),
        ));
        pre.push(Self::line(depth, &format!("(void){};", out)));
        out
    }

    pub(super) fn emit_export_wrapper(&mut self, f: &IrFunction) {
        let Some(symbol) = f.linkage.symbol() else { return };
        let specs = self.ffi_params(f);
        let ret_c = self.ffi_ret_c_type(f.ret);
        let plist = self.ffi_param_list_str(&specs);
        self.out.push_str(&format!("{} {}({}) {{\n", ret_c, symbol, plist));
        self.out.push_str("    if (!levy_global_ctx_ready) levy_init(0, NULL);\n");
        let mut call_args = vec!["&levy_global_ctx".to_string()];
        for spec in &specs {
            match &spec.kind {
                FfiParamKind::Value => {
                    call_args.push(spec.names[0].clone());
                }
                FfiParamKind::Slice { .. } => {
                    let d = &spec.names[0];
                    let l = &spec.names[1];
                    let cty = self.c_type(spec.ty);
                    let tmp = self.tmp_name("ffi_sl");
                    if spec.ty == IrType::SliceU8 {
                        self.out.push_str(&format!(
                            "    levy_slice {} = {{ (void *)({}), (int64_t)({}) }};\n",
                            tmp, d, l
                        ));
                    } else {
                        self.out.push_str(&format!("    {} {} = {{0}};\n", cty, tmp));
                        self.out.push_str(&format!(
                            "    {{ void *v = (void *)({}); memcpy((unsigned char *)&{} + 0, &v, sizeof v); }}\n",
                            d, tmp
                        ));
                        self.out.push_str(&format!(
                            "    {{ int64_t v = (int64_t)({}); memcpy((unsigned char *)&{} + 8, &v, sizeof v); }}\n",
                            l, tmp
                        ));
                    }
                    call_args.push(tmp);
                }
                FfiParamKind::ArrayPtr { .. } => {
                    let p = &spec.names[0];
                    let cty = self.c_type(spec.ty);
                    let tmp = self.tmp_name("ffi_arr");
                    self.out.push_str(&format!("    {} {} = {{0}};\n", cty, tmp));
                    self.out.push_str(&format!(
                        "    memcpy(&{}, (const void *)({}), sizeof {});\n",
                        tmp, p, tmp
                    ));
                    call_args.push(tmp);
                }
            }
        }
        if f.ret_stack_param {
            call_args.push("(size_t)0u".to_string());
        }
        let call_args_s = call_args.join(", ");
        if f.ret == IrType::Unit || f.ret == IrType::Never {
            self.out.push_str(&format!("    {}({});\n", f.c_name, call_args_s));
            self.out.push_str("    return;\n}\n\n");
            return;
        }
        let cty = self.c_type(f.ret);
        let rtmp = self.tmp_name("ffi_res");
        self.out.push_str(&format!(
            "    {} {} = {}({});\n",
            cty, rtmp, f.c_name, call_args_s
        ));
        if self.ffi_slice_info(f.ret).is_some() {
            if f.ret == IrType::SliceU8 {
                self.out.push_str(&format!("    return {};\n", rtmp));
            } else {
                self.out.push_str(&format!(
                    "    levy_slice out; memcpy(&out, &{}, sizeof out);\n    return out;\n",
                    rtmp
                ));
            }
        } else if self.ffi_array_info(f.ret).is_some() {
            let rname = self.ffi_array_type_name(f.ret);
            self.out.push_str(&format!(
                "    {} out; memcpy(&out, &{}, sizeof out);\n    return out;\n",
                rname, rtmp
            ));
        } else {
            self.out.push_str(&format!("    return {};\n", rtmp));
        }
        self.out.push_str("}\n\n");
    }
}
