//! OxideJS 原始值域内置实现：Number、Math、Boolean、Symbol、Date，加声明式
//! spec 汇总 `build_builtin_specs`。spec 表同时引用本
//! crate 的原始值域、`oxide_builtins_array` 的 Array、
//! `oxide_builtins_collections` 的 Map/Set/WeakMap/WeakSet、`oxide_runtime_api`
//! 的其余组合对象域（Object 等）、`oxide_builtins_string` 的 String/RegExp 与
//! `oxide_builtins_typed_arrays` 的 TypedArray/DataView，按目标 VM 类型单态化。
//! TypedArray/DataView 载荷类型与 vtable 在 `oxide_runtime_api::ta_view`，
//! runtime_api 的属性路径经 vtable 回到 `oxide_builtins_typed_arrays`。

pub mod boolean;
pub mod builtin_specs;
pub mod date;
pub mod math;
pub mod number;
pub mod symbol;

use std::mem::transmute;

use oxide_kernel::SharedBuffer;
use oxide_runtime_api::error::BuiltinError;
use oxide_runtime_api::ta_view::{TaIndexGate, TaVtable, TypedArrayData};
use oxide_runtime_api::NativeResult;
use oxide_runtime_api::VmHost;
use oxide_types::object::{JsObject, TypedArrayKind};
use oxide_types::value::JsValue;

/// fn 指针形态转写：VM 指针参数统一为 `*mut ()`，调用点按当前泛型实参还原
/// （仅 `Vm` 实例化下成立，与 `NativeFnPtr` 同纪律）。
macro_rules! cast {
    ($e:expr, $a:ty, $b:ty) => {
        unsafe { transmute::<$a, $b>($e) }
    };
}

/// 建目标 VM 类型的 TypedArray vtable。
pub fn ta_vtable<V: VmHost>() -> TaVtable {
    TaVtable {
        view_length: cast!(
            oxide_builtins_typed_arrays::typed_array::ta_view_length::<V>,
            fn(&V, &JsObject) -> usize,
            fn(*mut (), &JsObject) -> usize
        ),
        buffer_is_resizable: cast!(
            oxide_builtins_typed_arrays::array_buffer::ta_buffer_is_resizable::<V>,
            fn(&V, &JsObject) -> bool,
            fn(*mut (), &JsObject) -> bool
        ),
        index_gate: cast!(
            oxide_builtins_typed_arrays::typed_array::ta_index_gate::<V>,
            fn(&V, &JsObject, u32) -> TaIndexGate,
            fn(*mut (), &JsObject, u32) -> TaIndexGate
        ),
        get_data: cast!(
            oxide_builtins_typed_arrays::typed_array::get_typed_array_data::<V>,
            fn(&mut V, JsValue) -> Result<TypedArrayData, JsValue>,
            fn(*mut (), JsValue) -> Result<TypedArrayData, JsValue>
        ),
        live_length: oxide_builtins_typed_arrays::typed_array::ta_live_length as fn(TypedArrayData) -> usize,
        validate: cast!(
            oxide_builtins_typed_arrays::typed_array::ta_validate::<V>,
            fn(&mut V, TypedArrayData, bool) -> Result<TypedArrayData, JsValue>,
            fn(*mut (), TypedArrayData, bool) -> Result<TypedArrayData, JsValue>
        ),
        element_get: cast!(
            oxide_builtins_typed_arrays::typed_array::typed_array_element_get::<V>,
            fn(&mut V, &JsObject, u32) -> Result<JsValue, BuiltinError>,
            fn(*mut (), &JsObject, u32) -> Result<JsValue, BuiltinError>
        ),
        element_define: cast!(
            oxide_builtins_typed_arrays::typed_array::typed_array_element_define::<V>,
            fn(&mut V, &JsObject, u32, JsValue) -> Result<(), BuiltinError>,
            fn(*mut (), &JsObject, u32, JsValue) -> Result<(), BuiltinError>
        ),
        join: cast!(
            oxide_builtins_typed_arrays::typed_array::typed_array_join::<V>,
            fn(&mut V, &[u8]) -> NativeResult,
            fn(*mut (), &[u8]) -> NativeResult
        ),
        read_element: cast!(
            oxide_builtins_typed_arrays::typed_array::read_element::<V>,
            fn(&mut V, TypedArrayKind, &[u8], usize) -> JsValue,
            fn(*mut (), TypedArrayKind, &[u8], usize) -> JsValue
        ),
        write_element: cast!(
            oxide_builtins_typed_arrays::typed_array::write_element::<V>,
            fn(&mut V, TypedArrayKind, &mut [u8], usize, JsValue),
            fn(*mut (), TypedArrayKind, &mut [u8], usize, JsValue)
        ),
        write_element_shared: cast!(
            oxide_builtins_typed_arrays::typed_array::write_element_shared::<V>,
            fn(&mut V, TypedArrayKind, &SharedBuffer, usize, JsValue),
            fn(*mut (), TypedArrayKind, &SharedBuffer, usize, JsValue)
        ),
        element_value: cast!(
            oxide_builtins_typed_arrays::typed_array::ta_element_value::<V>,
            fn(&mut V, TypedArrayKind, JsValue) -> Result<JsValue, JsValue>,
            fn(*mut (), TypedArrayKind, JsValue) -> Result<JsValue, JsValue>
        ),
        to_integer_or_infinity: cast!(
            oxide_builtins_typed_arrays::typed_array::ta_to_integer_or_infinity::<V>,
            fn(&mut V, JsValue) -> Result<f64, JsValue>,
            fn(*mut (), JsValue) -> Result<f64, JsValue>
        ),
        proto_ptr: cast!(
            oxide_builtins_typed_arrays::typed_array::typed_array_proto_ptr::<V>,
            fn(&mut V, TypedArrayKind) -> *mut JsObject,
            fn(*mut (), TypedArrayKind) -> *mut JsObject
        ),
        create: cast!(
            oxide_builtins_typed_arrays::typed_array::create_typed_array::<V>,
            fn(&mut V, TypedArrayKind, JsValue, usize, usize, bool, JsValue) -> *mut JsObject,
            fn(*mut (), TypedArrayKind, JsValue, usize, usize, bool, JsValue) -> *mut JsObject
        ),
    }
}

/// 注入 TypedArray vtable（幂等，首注生效）；与 `register_builtin_specs`
/// 同批调用，先于任何 VM 构造。
pub fn register_ta_vtable<V: VmHost>() {
    oxide_runtime_api::ta_view::register_ta_vtable(ta_vtable::<V>());
}
