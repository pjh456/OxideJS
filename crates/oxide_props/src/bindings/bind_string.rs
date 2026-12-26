use oxide_kernel::builtin::StringMethods;
use oxide_runtime_api::{BuiltinCtorSlot, BuiltinTarget};
use oxide_types::object::JsObject;

use crate::bindings::builtin_registry::{
    ctor_fn_for, install_ctor_global_name, install_ctor_length, install_proto_methods, install_proto_symbol_methods,
    spec_fn_ptr, BindEnv,
};
use crate::bindings::{configure_native_constructor, kernel_env};

/// 把 String 构造器与原型方法绑定到 global。
///
/// `realm_id` 是目标所属 realm 的编号：`@@iterator` 符号键按 (realm 编号, 局部
/// 下标) 编码，realm 编号为 0 时与旧编码逐字节一致。
pub fn bind_string(env: BindEnv<'_>, global: &mut JsObject) {
    let string_methods = StringMethods {
        from_char_code: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::StringConstructor, "fromCharCode"),
        index_of: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "indexOf"),
        includes: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "includes"),
        char_at: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "charAt"),
        char_code_at: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "charCodeAt"),
        concat: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "concat"),
        slice: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "slice"),
        substring: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "substring"),
        to_upper_case: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "toUpperCase"),
        to_lower_case: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "toLowerCase"),
        to_locale_upper_case: spec_fn_ptr(
            BuiltinTarget::ProtoMethod,
            BuiltinCtorSlot::StringConstructor,
            "toLocaleUpperCase",
        ),
        to_locale_lower_case: spec_fn_ptr(
            BuiltinTarget::ProtoMethod,
            BuiltinCtorSlot::StringConstructor,
            "toLocaleLowerCase",
        ),
        locale_compare: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "localeCompare"),
        trim: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "trim"),
        repeat: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "repeat"),
        pad_start: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "padStart"),
        pad_end: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "padEnd"),
        starts_with: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "startsWith"),
        ends_with: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "endsWith"),
        split: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "split"),
        replace: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "replace"),
        match_fn: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "match"),
        search: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "search"),
        trim_start: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "trimStart"),
        trim_end: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "trimEnd"),
        code_point_at: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "codePointAt"),
        normalize: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "normalize"),
        match_all: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "matchAll"),
        replace_all: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "replaceAll"),
        value_of: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "valueOf"),
        substr: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "substr"),
        at: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "at"),
        last_index_of: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "lastIndexOf"),
        from_code_point: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::StringConstructor, "fromCodePoint"),
        is_well_formed: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "isWellFormed"),
        to_well_formed: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "toWellFormed"),
        from_raw: spec_fn_ptr(BuiltinTarget::CtorMethod, BuiltinCtorSlot::StringConstructor, "raw"),
        anchor: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "anchor"),
        big: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "big"),
        blink: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "blink"),
        bold: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "bold"),
        fixed: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "fixed"),
        fontcolor: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "fontcolor"),
        fontsize: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "fontsize"),
        italics: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "italics"),
        link: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "link"),
        small: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "small"),
        strike: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "strike"),
        sub: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "sub"),
        sup: spec_fn_ptr(BuiltinTarget::ProtoMethod, BuiltinCtorSlot::StringConstructor, "sup"),
    };
    oxide_kernel::builtin::BuiltinWorld::bind_string_methods(kernel_env(env), &string_methods);

    let slot = BuiltinCtorSlot::StringConstructor;
    let ctor_ptr = env.world().string_constructor.as_ptr() as *mut JsObject;
    let ctor = unsafe { &mut *ctor_ptr };
    configure_native_constructor(ctor, ctor_fn_for(BuiltinCtorSlot::StringConstructor), 1);
    // String.length = 1，描述符 { writable:false, enumerable:false, configurable:true }。
    install_ctor_length(env, ctor, 1);

    let proto_ptr = env.world().string_proto.as_ptr() as *mut JsObject;
    let proto = unsafe { &mut *proto_ptr };
    install_proto_methods(env, proto, slot);
    // String.prototype[@@iterator]：逐 code point 迭代字符；name 属性按规范
    // 落 "[Symbol.iterator]"。
    install_proto_symbol_methods(env, proto, slot);
    // 捕获默认迭代器函数对象指针写入 world：String 臂覆盖判定以此做指针比较。
    // 此时槽为初始数据属性（用户覆盖尚未可能），读回即默认函数本体。
    let iter_key = oxide_types::private_key::encode_symbol_key(env.realm_id, 0);
    if let Some(pos) = env.shape_forge().lookup_position(proto.shape_id(), iter_key) {
        let v = proto.get_prop_at(pos);
        if v.is_object() {
            env.world().string_default_iterator.set(v.as_js_object_ptr() as *const JsObject);
        }
    }

    install_ctor_global_name(env, global, slot);
}
