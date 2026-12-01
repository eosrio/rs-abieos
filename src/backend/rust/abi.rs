use std::collections::BTreeSet;
use std::sync::OnceLock;

use super::abi_def::{AbiDef, EnumDef, EnumValueDef, FieldDef, StructDef};
use super::builtins::{BUILTINS, read_builtin, write_builtin};
use super::config::CodecOptions;
use super::fnv::{FnvMap, fnv_map_with_capacity};
use super::istr::IStr;
use super::json::{Json, parse_json, quote_json};
use super::name::{name_to_string_value, string_to_name_value};
use super::stream::{Reader, Writer};

#[derive(Clone)]
pub(crate) enum TypeKind {
    Builtin,
    Alias(IStr),
    Optional(IStr),
    Extension(IStr),
    Array(IStr),
    FixedArray(IStr, usize),
    Struct(std::sync::Arc<[FieldDef]>),
    Variant(std::sync::Arc<[IStr]>),
    Enum(std::sync::Arc<EnumDef>),
}

fn enum_underlying_bounds(type_name: &str) -> Option<(i64, i64)> {
    match type_name {
        "int8" => Some((i8::MIN as i64, i8::MAX as i64)),
        "int16" => Some((i16::MIN as i64, i16::MAX as i64)),
        "int32" => Some((i32::MIN as i64, i32::MAX as i64)),
        "int64" | "int128" => Some((i64::MIN, i64::MAX)),
        "uint8" => Some((0, u8::MAX as i64)),
        "uint16" => Some((0, u16::MAX as i64)),
        "uint32" => Some((0, u32::MAX as i64)),
        "uint64" | "uint128" => Some((0, i64::MAX)),
        _ => None,
    }
}

/// Match `wire-sysio` `find_enum_member_by_name`:
/// 1. Exact match on `member.name == name_str`
/// 2. Unique suffix match after the last `'_'` (`member.name.rfind('_')`)
///    - If 2+ members match the suffix, returns `Err(())` (ambiguous).
fn find_enum_member_by_name(values: &[EnumValueDef], name_str: &str) -> Result<Option<i64>, ()> {
    for member in values {
        if member.name.as_str() == name_str {
            return Ok(Some(member.value));
        }
    }
    let mut found: Option<i64> = None;
    for member in values {
        if let Some(pos) = member.name.rfind('_')
            && &member.name[pos + 1..] == name_str
        {
            if found.is_some() {
                return Err(());
            }
            found = Some(member.value);
        }
    }
    Ok(found)
}

#[derive(Clone)]
pub(crate) struct Abi {
    pub(crate) action_types: FnvMap<u64, IStr>,
    pub(crate) table_types: FnvMap<u64, IStr>,
    // Wire table names are free-form strings. Some cannot be represented by
    // legacy EOSIO names, so keep their identity separate from the numeric API.
    table_names: Option<FnvMap<IStr, IStr>>,
    pub(crate) action_result_types: FnvMap<u64, IStr>,
    types: FnvMap<IStr, TypeKind>,
    options: CodecOptions,
}

/// The builtin type table never changes, so build it once and clone it
/// (inline `IStr` clones are `memcpy`) instead of re-constructing ~36 keys on
/// every ABI load. This is a large fraction of the fixed cost for small ABIs.
fn builtin_types() -> &'static FnvMap<IStr, TypeKind> {
    static CACHE: OnceLock<FnvMap<IStr, TypeKind>> = OnceLock::new();
    CACHE.get_or_init(|| {
        let mut types = fnv_map_with_capacity(BUILTINS.len() + 1);
        for name in BUILTINS {
            types.insert(IStr::from(*name), TypeKind::Builtin);
        }
        types.insert(
            IStr::from("extended_asset"),
            TypeKind::Struct(
                vec![
                    FieldDef {
                        name: IStr::from("quantity"),
                        type_name: IStr::from("asset"),
                    },
                    FieldDef {
                        name: IStr::from("contract"),
                        type_name: IStr::from("name"),
                    },
                ]
                .into(),
            ),
        );
        types
    })
}

impl Abi {
    pub(crate) fn builtin_only() -> Self {
        // Builtins live in the shared static; `types` stays empty and lookups
        // fall back to it. No 37-entry map clone per construction.
        Abi {
            action_types: FnvMap::default(),
            table_types: FnvMap::default(),
            table_names: None,
            action_result_types: FnvMap::default(),
            types: FnvMap::default(),
            options: CodecOptions::default(),
        }
    }

    pub(crate) fn options(&self) -> &CodecOptions {
        &self.options
    }

    pub(crate) fn set_options(&mut self, options: CodecOptions) -> Result<(), String> {
        options.validate()?;
        self.options = options;
        Ok(())
    }

    /// Resolve a type name against this ABI's own types, falling back to the
    /// shared builtin table. Replaces cloning all builtins into every `Abi`.
    fn known(&self, name: &str) -> Option<TypeKind> {
        self.types
            .get(name)
            .or_else(|| builtin_types().get(name))
            .cloned()
    }

    pub(crate) fn from_def(def: &AbiDef) -> Result<Self, String> {
        def.check_version()?;
        let is_sysio = def.is_sysio();
        let mut abi = Abi {
            action_types: def
                .actions
                .iter()
                .map(|a| (a.name, a.type_name.clone()))
                .collect(),
            table_types: def
                .tables
                .iter()
                .filter(|t| !is_sysio || name_to_string_value(t.name) == t.name_str.as_str())
                .map(|t| (t.name, t.type_name.clone()))
                .collect(),
            table_names: is_sysio.then(|| {
                def.tables
                    .iter()
                    .map(|t| (t.name_str.clone(), t.type_name.clone()))
                    .collect()
            }),
            action_result_types: def
                .action_results
                .iter()
                .map(|r| (r.name, r.result_type.clone()))
                .collect(),
            // Only ABI-defined and compound types; builtins resolve via the
            // shared static (see `known`). Pre-sized to avoid rehashing.
            types: fnv_map_with_capacity(
                def.types.len() + def.structs.len() + def.variants.len() + def.enums.len(),
            ),
            options: CodecOptions::default(),
        };
        for t in &def.types {
            if t.new_type_name.is_empty() {
                return Err("Missing name".into());
            }
            if builtin_types().contains_key(&*t.new_type_name)
                || abi
                    .types
                    .insert(
                        t.new_type_name.clone(),
                        TypeKind::Alias(t.type_name.clone()),
                    )
                    .is_some()
            {
                return Err("Redefined type".into());
            }
        }
        for s in &def.structs {
            if s.name.is_empty() {
                return Err("Missing name".into());
            }
            if builtin_types().contains_key(&*s.name)
                || abi
                    .types
                    .insert(s.name.clone(), TypeKind::Struct(Vec::new().into()))
                    .is_some()
            {
                return Err("Redefined type".into());
            }
        }
        for v in &def.variants {
            if v.name.is_empty() {
                return Err("Missing name".into());
            }
            if builtin_types().contains_key(&*v.name)
                || abi
                    .types
                    .insert(v.name.clone(), TypeKind::Variant(v.types.clone()))
                    .is_some()
            {
                return Err("Redefined type".into());
            }
        }
        for e in &def.enums {
            if e.name.is_empty() {
                return Err("Missing name".into());
            }
            let (min_val, max_val) = enum_underlying_bounds(&e.type_name)
                .ok_or_else(|| format!("Invalid enum underlying type: {}", e.type_name))?;
            let mut seen_names = BTreeSet::new();
            let mut seen_values = BTreeSet::new();
            for v in e.values.iter() {
                if !seen_names.insert(v.name.as_str()) {
                    return Err(format!(
                        "Duplicate enum value name '{}' in enum '{}'",
                        v.name, e.name
                    ));
                }
                if !seen_values.insert(v.value) {
                    return Err(format!(
                        "Duplicate enum value {} in enum '{}'",
                        v.value, e.name
                    ));
                }
                if v.value < min_val || v.value > max_val {
                    return Err(format!(
                        "Enum value {} out of range for underlying type '{}' in enum '{}'",
                        v.value, e.type_name, e.name
                    ));
                }
            }
            if builtin_types().contains_key(&*e.name)
                || abi
                    .types
                    .insert(
                        e.name.clone(),
                        TypeKind::Enum(std::sync::Arc::new(e.clone())),
                    )
                    .is_some()
            {
                return Err("Redefined type".into());
            }
        }
        let mut structs: FnvMap<IStr, &StructDef> = fnv_map_with_capacity(def.structs.len());
        for s in &def.structs {
            structs.insert(s.name.clone(), s);
        }
        // Sort so resolution order (and therefore the first error surfaced for
        // a malformed ABI) is deterministic and identical to the previous
        // ordered-map behavior, preserving `check_error` parity with C++.
        let mut names: Vec<IStr> = structs.keys().cloned().collect();
        names.sort_unstable();
        for name in names {
            let fields = abi.resolve_struct_fields(&structs, &name, 0)?;
            abi.types.insert(name, TypeKind::Struct(fields.into()));
        }
        for s in &def.structs {
            for f in s.fields.iter() {
                abi.ensure_type(&f.type_name, 0)?;
            }
        }
        for v in &def.variants {
            for t in v.types.iter() {
                abi.ensure_type(t, 0)?;
            }
        }
        let mut all_names: Vec<IStr> = abi.types.keys().cloned().collect();
        all_names.sort_unstable();
        for name in all_names {
            abi.ensure_type(&name, 0)?;
        }
        Ok(abi)
    }

    pub(crate) fn type_for_table_name(&self, table: &str) -> Option<&str> {
        match &self.table_names {
            Some(names) => names.get(table),
            None => self.table_types.get(&string_to_name_value(table)),
        }
        .map(|ty| ty.as_str())
    }

    fn resolve_struct_fields(
        &mut self,
        structs: &FnvMap<IStr, &StructDef>,
        name: &str,
        depth: usize,
    ) -> Result<Vec<FieldDef>, String> {
        if depth >= 32 {
            return Err("Recursion limit reached".into());
        }
        let s = structs
            .get(name)
            .ok_or_else(|| "Unknown type".to_string())?;
        let mut fields = Vec::new();
        if !s.base.is_empty() {
            if structs.contains_key(&s.base) {
                fields.extend(self.resolve_struct_fields(structs, &s.base, depth + 1)?);
            } else {
                match self.ensure_type(&s.base, depth + 1)? {
                    TypeKind::Struct(base_fields) => fields.extend(base_fields.iter().cloned()),
                    _ => return Err("Base not a struct".into()),
                }
            }
        }
        fields.extend(s.fields.iter().cloned());
        Ok(fields)
    }

    fn ensure_type(&mut self, name: &str, depth: usize) -> Result<TypeKind, String> {
        if depth >= 32 {
            return Err("Recursion limit reached".into());
        }
        if let Some(kind) = self.known(name) {
            if let TypeKind::Alias(target) = kind {
                let resolved = self.ensure_type(&target, depth + 1)?;
                if matches!(resolved, TypeKind::Extension(_)) {
                    return Err("Extension typedef not allowed".into());
                }
                return Ok(resolved);
            }
            return Ok(kind);
        }
        let kind = if let Some(base) = name.strip_suffix('?') {
            let base_kind = self.ensure_type(base, depth + 1)?;
            if matches!(base_kind, TypeKind::Optional(_) | TypeKind::Extension(_)) {
                return Err(format!("Invalid optional nesting for type: {}", name));
            }
            TypeKind::Optional(IStr::from(base))
        } else if let Some(base) = name.strip_suffix("[]") {
            let base_kind = self.ensure_type(base, depth + 1)?;
            if matches!(base_kind, TypeKind::Optional(_) | TypeKind::Extension(_)) {
                return Err(format!("Invalid array nesting for type: {}", name));
            }
            TypeKind::Array(IStr::from(base))
        } else if let Some(base) = name.strip_suffix('$') {
            let base_kind = self.ensure_type(base, depth + 1)?;
            if matches!(base_kind, TypeKind::Extension(_)) {
                return Err(format!("Invalid extension nesting for type: {}", name));
            }
            TypeKind::Extension(IStr::from(base))
        } else if name.ends_with(']') {
            let idx = name.rfind('[').ok_or_else(|| {
                "']' character found without matching '[' in type specification".to_string()
            })?;
            let size_text = &name[idx + 1..name.len() - 1];
            if size_text.starts_with('+') {
                return Err("Unexpected size specification for fixed array type".into());
            }
            if size_text.starts_with('0') && size_text.len() > 1 {
                return Err(
                    "Leading zeros not allowed for fixed array lengrh specification".into(),
                );
            }
            let size: isize = size_text
                .parse()
                .map_err(|_| "Unexpected size specification for fixed array type".to_string())?;
            if size == 0 {
                return Err("Zero size fixed arrays not allowed".into());
            }
            if size < 0 {
                return Err("Negative size fixed arrays not allowed".into());
            }
            let base = &name[..idx];
            let base_kind = self.ensure_type(base, depth + 1)?;
            if matches!(base_kind, TypeKind::Optional(_) | TypeKind::Extension(_)) {
                return Err(format!("Invalid array nesting for type: {}", name));
            }
            TypeKind::FixedArray(IStr::from(base), size as usize)
        } else {
            return Err(format!("unknown type \"{}\"", name));
        };
        self.types.insert(IStr::from(name), kind.clone());
        Ok(kind)
    }

    pub(crate) fn json_to_bin(
        &mut self,
        type_name: &str,
        json: &str,
        reorderable: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        self.json_to_bin_with_strict_write(
            type_name,
            json,
            reorderable,
            self.options.strict_write,
            out,
        )
    }

    pub(crate) fn json_to_bin_with_strict_write(
        &mut self,
        type_name: &str,
        json: &str,
        reorderable: bool,
        strict_write: bool,
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        self.ensure_type(type_name, 0)?;
        let value = parse_json(json)?;
        out.clear();
        let mut w = Writer::new(out);
        let mut skipped_extension = false;
        self.write_json_value(
            type_name,
            &value,
            &mut w,
            true,
            reorderable,
            strict_write,
            &mut skipped_extension,
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn write_json_value(
        &mut self,
        type_name: &str,
        value: &Json,
        w: &mut Writer,
        allow_extensions: bool,
        reorderable: bool,
        strict_write: bool,
        skipped_extension: &mut bool,
    ) -> Result<(), String> {
        if let Some(TypeKind::Alias(target)) = self.types.get(type_name).cloned() {
            return self.write_json_value(
                &target,
                value,
                w,
                allow_extensions,
                reorderable,
                strict_write,
                skipped_extension,
            );
        }
        match self.ensure_type(type_name, 0)? {
            TypeKind::Alias(target) => self.write_json_value(
                &target,
                value,
                w,
                allow_extensions,
                reorderable,
                strict_write,
                skipped_extension,
            ),
            TypeKind::Optional(base) => {
                if matches!(value, Json::Null) {
                    w.push(0);
                } else {
                    w.push(1);
                    self.write_json_value(
                        &base,
                        value,
                        w,
                        allow_extensions,
                        reorderable,
                        strict_write,
                        skipped_extension,
                    )?;
                }
                Ok(())
            }
            TypeKind::Extension(base) => self.write_json_value(
                &base,
                value,
                w,
                allow_extensions,
                reorderable,
                strict_write,
                skipped_extension,
            ),
            TypeKind::Array(base) => {
                let arr = value.as_array()?;
                w.varuint32(arr.len() as u32);
                for item in arr {
                    self.write_json_value(
                        &base,
                        item,
                        w,
                        false,
                        reorderable,
                        strict_write,
                        skipped_extension,
                    )?;
                }
                Ok(())
            }
            TypeKind::FixedArray(base, size) => {
                let arr = value.as_array()?;
                if arr.len() != size {
                    return Err("incorrect size for fixed array".into());
                }
                for item in arr {
                    self.write_json_value(
                        &base,
                        item,
                        w,
                        false,
                        reorderable,
                        strict_write,
                        skipped_extension,
                    )?;
                }
                Ok(())
            }
            TypeKind::Struct(fields) => self.write_struct_json(
                &fields,
                value,
                w,
                allow_extensions,
                reorderable,
                strict_write,
            ),
            TypeKind::Variant(types) => {
                let arr = value.as_array()?;
                if arr.len() != 2 {
                    return Err(r#"Expected variant: ["type", value]"#.into());
                }
                let variant_type = arr[0].as_str_like()?;
                let idx = types
                    .iter()
                    .position(|t| &**t == variant_type)
                    .ok_or_else(|| "Invalid type for variant".to_string())?;
                w.varuint32(idx as u32);
                self.write_json_value(
                    &types[idx],
                    &arr[1],
                    w,
                    allow_extensions,
                    reorderable,
                    strict_write,
                    skipped_extension,
                )
            }
            TypeKind::Enum(enum_def) => {
                // Only JSON strings participate in member-name resolution.
                // Numeric tokens must retain their underlying integer value,
                // even if a member has the same spelling or numeric suffix.
                if matches!(value, Json::Number(_)) {
                    return write_builtin(
                        &enum_def.type_name,
                        value,
                        w,
                        &self.options,
                        strict_write,
                    );
                }
                let s = value.as_str_like()?;
                match find_enum_member_by_name(&enum_def.values, s) {
                    Ok(Some(member_val)) => {
                        let num_json =
                            Json::String(std::borrow::Cow::Owned(member_val.to_string()));
                        write_builtin(
                            &enum_def.type_name,
                            &num_json,
                            w,
                            &self.options,
                            strict_write,
                        )
                    }
                    Err(()) => Err(format!(
                        "Unknown or ambiguous enum value '{}' for enum '{}'",
                        s, enum_def.name
                    )),
                    Ok(None) => {
                        write_builtin(&enum_def.type_name, value, w, &self.options, strict_write)
                            .map_err(|e| {
                                if e == "Expected integer" {
                                    format!(
                                        "Unknown or ambiguous enum value '{}' for enum '{}'",
                                        s, enum_def.name
                                    )
                                } else {
                                    e
                                }
                            })
                    }
                }
            }
            TypeKind::Builtin => write_builtin(type_name, value, w, &self.options, strict_write),
        }
    }

    fn write_struct_json(
        &mut self,
        fields: &[FieldDef],
        value: &Json,
        w: &mut Writer,
        allow_extensions: bool,
        reorderable: bool,
        strict_write: bool,
    ) -> Result<(), String> {
        let obj = value.as_object()?;
        if strict_write {
            let mut input_keys = BTreeSet::new();
            for (k, _) in obj {
                if !input_keys.insert(k.as_ref()) {
                    return Err(format!("Duplicate field \"{}\"", k));
                }
            }
        }
        let mut skipped = false;
        let mut seen = BTreeSet::new();
        for (idx, field) in fields.iter().enumerate() {
            let found = if reorderable {
                // Use reverse search to match C++ std::map last-wins behavior
                // for duplicate keys: RapidJSON feeds keys into std::map which
                // overwrites previous entries, effectively keeping the last value.
                obj.iter().rev().find(|(k, _)| k.as_ref() == &*field.name)
            } else {
                obj.get(idx).filter(|(k, _)| k.as_ref() == &*field.name)
            };
            let Some((_, field_value)) = found else {
                if matches!(
                    self.ensure_type(&field.type_name, 0)?,
                    TypeKind::Extension(_)
                ) && allow_extensions
                {
                    skipped = true;
                    continue;
                }
                return Err(format!("expected field \"{}\"", field.name));
            };
            if skipped {
                return Err("Unexpected field".into());
            }
            seen.insert(field.name.as_ref());
            let field_allow = allow_extensions && idx + 1 == fields.len();
            self.write_json_value(
                &field.type_name,
                field_value,
                w,
                field_allow,
                reorderable,
                strict_write,
                &mut skipped,
            )?;
        }
        // In reorderable lenient mode, C++ does not check for extra fields: the
        // jvalue_to_bin path iterates over struct fields and looks each up in
        // the std::map, silently ignoring any extra keys.  Ordered (streaming
        // SAX) mode and strict_write mode reject unexpected extra fields.
        if (!reorderable || strict_write) && obj.iter().any(|(k, _)| !seen.contains(k.as_ref())) {
            return Err("Unexpected field".into());
        }
        Ok(())
    }

    pub(crate) fn bin_to_json(&mut self, type_name: &str, data: &[u8]) -> Result<String, String> {
        let mut out = String::new();
        self.bin_to_json_into(type_name, data, &mut out)?;
        Ok(out)
    }

    /// Deserialize into a caller-owned `out`, reusing its allocation (clears it first).
    pub(crate) fn bin_to_json_into(
        &mut self,
        type_name: &str,
        data: &[u8],
        out: &mut String,
    ) -> Result<(), String> {
        self.bin_to_json_into_with_strict_read(type_name, data, self.options.strict_read, out)
    }

    pub(crate) fn bin_to_json_into_with_strict_read(
        &mut self,
        type_name: &str,
        data: &[u8],
        strict_read: bool,
        out: &mut String,
    ) -> Result<(), String> {
        out.clear();
        let mut r = Reader::new(data);
        self.read_json_value(type_name, &mut r, out, true, strict_read)?;
        if strict_read && r.remaining() != 0 {
            return Err(format!(
                "trailing bytes in binary payload: {} bytes remaining",
                r.remaining()
            ));
        }
        Ok(())
    }

    fn read_json_value(
        &mut self,
        type_name: &str,
        r: &mut Reader,
        out: &mut String,
        allow_extensions: bool,
        strict_read: bool,
    ) -> Result<(), String> {
        if let Some(TypeKind::Alias(target)) = self.types.get(type_name).cloned() {
            return self.read_json_value(&target, r, out, allow_extensions, strict_read);
        }
        match self.ensure_type(type_name, 0)? {
            TypeKind::Alias(target) => {
                self.read_json_value(&target, r, out, allow_extensions, strict_read)
            }
            TypeKind::Optional(base) => {
                let flag = r.byte()?;
                if strict_read && flag > 1 {
                    return Err(format!(
                        "invalid optional flag 0x{flag:02x} (expected 0 or 1)"
                    ));
                }
                if flag == 0 {
                    out.push_str("null");
                } else {
                    self.read_json_value(&base, r, out, allow_extensions, strict_read)?;
                }
                Ok(())
            }
            TypeKind::Extension(base) => {
                self.read_json_value(&base, r, out, allow_extensions, strict_read)
            }
            TypeKind::Array(base) => {
                let len = r.varuint32_with_mode(strict_read)? as usize;
                out.push('[');
                for i in 0..len {
                    if i != 0 {
                        out.push(',');
                    }
                    self.read_json_value(&base, r, out, false, strict_read)?;
                }
                out.push(']');
                Ok(())
            }
            TypeKind::FixedArray(base, size) => {
                out.push('[');
                for i in 0..size {
                    if i != 0 {
                        out.push(',');
                    }
                    self.read_json_value(&base, r, out, false, strict_read)?;
                }
                out.push(']');
                Ok(())
            }
            TypeKind::Struct(fields) => {
                out.push('{');
                let mut wrote = false;
                for (idx, field) in fields.iter().enumerate() {
                    if r.remaining() == 0
                        && matches!(
                            self.ensure_type(&field.type_name, 0)?,
                            TypeKind::Extension(_)
                        )
                        && allow_extensions
                    {
                        continue;
                    }
                    if wrote {
                        out.push(',');
                    }
                    wrote = true;
                    quote_json(&field.name, out);
                    out.push(':');
                    self.read_json_value(
                        &field.type_name,
                        r,
                        out,
                        allow_extensions && idx + 1 == fields.len(),
                        strict_read,
                    )?;
                }
                out.push('}');
                Ok(())
            }
            TypeKind::Variant(types) => {
                let idx = r.varuint32_with_mode(strict_read)? as usize;
                let ty = types
                    .get(idx)
                    .ok_or_else(|| "bad variant index".to_string())?
                    .clone();
                out.push('[');
                quote_json(&ty, out);
                out.push(',');
                self.read_json_value(&ty, r, out, allow_extensions, strict_read)?;
                out.push(']');
                Ok(())
            }
            TypeKind::Enum(enum_def) => {
                let (val_opt, fallback_str, quote_fallback) = match enum_def.type_name.as_str() {
                    "int8" => {
                        let v = r.byte()? as i8 as i64;
                        (Some(v), v.to_string(), false)
                    }
                    "uint8" => {
                        let v = r.byte()? as i64;
                        (Some(v), v.to_string(), false)
                    }
                    "int16" => {
                        let v = r.i16()? as i64;
                        (Some(v), v.to_string(), false)
                    }
                    "uint16" => {
                        let v = r.u16()? as i64;
                        (Some(v), v.to_string(), false)
                    }
                    "int32" => {
                        let v = r.i32()? as i64;
                        (Some(v), v.to_string(), false)
                    }
                    "uint32" => {
                        let v = r.u32()? as i64;
                        (Some(v), v.to_string(), false)
                    }
                    "int64" => {
                        let v = r.i64()?;
                        (Some(v), v.to_string(), true)
                    }
                    "uint64" => {
                        let u = r.u64()?;
                        (i64::try_from(u).ok(), u.to_string(), true)
                    }
                    "int128" => {
                        let v = r.i128()?;
                        (i64::try_from(v).ok(), v.to_string(), true)
                    }
                    "uint128" => {
                        let u = r.u128()?;
                        (i64::try_from(u).ok(), u.to_string(), true)
                    }
                    other => {
                        return Err(format!("Invalid enum underlying type: {}", other));
                    }
                };
                if let Some(val) = val_opt
                    && let Some(member) = enum_def.values.iter().find(|m| m.value == val)
                {
                    quote_json(&member.name, out);
                    return Ok(());
                }
                // A quoted wide-integer fallback could be interpreted as a
                // symbolic member (or ambiguous suffix) on re-encoding. Emit
                // a numeric token in that case to preserve its integer value.
                if quote_fallback
                    && matches!(
                        find_enum_member_by_name(&enum_def.values, &fallback_str),
                        Ok(None)
                    )
                {
                    quote_json(&fallback_str, out);
                } else {
                    out.push_str(&fallback_str);
                }
                Ok(())
            }
            TypeKind::Builtin => read_builtin(type_name, r, out, &self.options, strict_read),
        }
    }
}
