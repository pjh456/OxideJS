//! 内置绑定声明式注册表：`BuiltinSpec` 描述一条内置绑定（名称、安装目标、
//! 形参个数与 native 函数项指针），`BuiltinRegistry` 聚合 spec 表。
//! 进程级静态钩子 [`register_builtin_registry`] 由入口侧注入一次，全部
//! session 创建路径经 [`builtin_registry`] 读取同一份表。

use std::sync::OnceLock;

/// 内置 spec 的安装目标（安装模式）。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BuiltinTarget {
    /// global object 上的普通函数（含 `__module*` 模块求值辅助）。
    GlobalFunction,
    /// global object 上注册的核心构造器。
    GlobalConstructor,
    /// Object 原型上的命名方法。
    ObjectProtoMethod,
    /// Function 原型上的命名方法。
    FunctionProtoMethod,
    /// Error 原型上的命名方法。
    ErrorProtoMethod,
    /// Reflect 单例对象上的命名方法。
    ReflectMethod,
    /// console 对象上的命名方法。
    ConsoleMethod,
    /// ShadowRealm 原型上的命名方法。
    ShadowRealmProtoMethod,
}

/// 核心构造器槽位（`BuiltinTarget::GlobalConstructor` 的安装来源）。
/// `BuiltinWorld` P 字段槽位由构造器安装器直接解析；Error 子类型、stub 与
/// ShadowRealm 槽位仅作判别，构造器本体由专用安装器 Box 自建。
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BuiltinCtorSlot {
    /// `BuiltinWorld::object_constructor`。
    ObjectConstructor,
    /// `BuiltinWorld::function_constructor`。
    FunctionConstructor,
    /// `BuiltinWorld::error_constructor`。
    ErrorConstructor,
    /// `BuiltinWorld::type_error_proto` 对应的 Box 子类型构造器。
    TypeErrorConstructor,
    /// `BuiltinWorld::reference_error_proto` 对应的 Box 子类型构造器。
    ReferenceErrorConstructor,
    /// `BuiltinWorld::range_error_proto` 对应的 Box 子类型构造器。
    RangeErrorConstructor,
    /// `BuiltinWorld::syntax_error_proto` 对应的 Box 子类型构造器。
    SyntaxErrorConstructor,
    /// `BuiltinWorld::uri_error_proto` 对应的 Box 子类型构造器。
    URIErrorConstructor,
    /// `BuiltinWorld::eval_error_proto` 对应的 Box 子类型构造器。
    EvalErrorConstructor,
    /// `BuiltinWorld::suppressed_error_proto` 对应的 Box 子类型构造器。
    SuppressedErrorConstructor,
    /// WeakRef stub 构造器（Box 自建，原型带 constructor 回指）。
    WeakRefStub,
    /// FinalizationRegistry stub 构造器（Box 自建，原型带 constructor 回指）。
    FinalizationRegistryStub,
    /// ShadowRealm 构造器（VM 原生实现，Box 自建）。
    ShadowRealm,
}

/// 单条内置绑定的声明式描述。
///
/// `fn_ptr` 是单态化到目标 VM 的 `fn(&mut V, &[u8]) -> NativeResult` 函数项
/// 指针转成的 `*const ()`，安装器经 `NativeFnPtr::from_raw` 转回。
pub struct BuiltinSpec {
    /// 属性名（global 或原型上的键）。
    pub name: &'static str,
    /// 安装目标。
    pub target: BuiltinTarget,
    /// 构造器槽位（仅 `GlobalConstructor` 有意义）。
    pub ctor_slot: BuiltinCtorSlot,
    /// 形参个数（Function.length）。
    pub nargs: u8,
    /// native 函数项指针。
    pub fn_ptr: *const (),
}

// SAFETY: fn_ptr 指向不可变代码段，函数项生命周期覆盖进程；注册表经静态
// 钩子一次性注入，注入后只读。
unsafe impl Send for BuiltinSpec {}
unsafe impl Sync for BuiltinSpec {}

impl BuiltinSpec {
    /// global 普通函数 spec。
    pub const fn global_function(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::GlobalFunction,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            fn_ptr,
        }
    }
    /// 核心构造器 spec（global 槽 + 构造器面）。
    pub const fn global_constructor(
        name: &'static str, ctor_slot: BuiltinCtorSlot, nargs: u8, fn_ptr: *const (),
    ) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::GlobalConstructor,
            ctor_slot,
            nargs,
            fn_ptr,
        }
    }
    /// Object 原型命名方法 spec。
    pub const fn object_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ObjectProtoMethod,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            fn_ptr,
        }
    }
    /// Function 原型命名方法 spec。
    pub const fn function_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::FunctionProtoMethod,
            ctor_slot: BuiltinCtorSlot::FunctionConstructor,
            nargs,
            fn_ptr,
        }
    }
    /// Error 原型命名方法 spec。
    pub const fn error_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ErrorProtoMethod,
            ctor_slot: BuiltinCtorSlot::ErrorConstructor,
            nargs,
            fn_ptr,
        }
    }
    /// Reflect 单例方法 spec。
    pub const fn reflect_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ReflectMethod,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            fn_ptr,
        }
    }
    /// console 方法 spec。
    pub const fn console_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ConsoleMethod,
            ctor_slot: BuiltinCtorSlot::ObjectConstructor,
            nargs,
            fn_ptr,
        }
    }
    /// ShadowRealm 原型命名方法 spec。
    pub const fn shadow_realm_proto_method(name: &'static str, nargs: u8, fn_ptr: *const ()) -> Self {
        BuiltinSpec {
            name,
            target: BuiltinTarget::ShadowRealmProtoMethod,
            ctor_slot: BuiltinCtorSlot::ShadowRealm,
            nargs,
            fn_ptr,
        }
    }
}

/// 内置 spec 集合：`specs()` 给全表，`by_target` 按安装目标过滤。
pub struct BuiltinRegistry {
    specs: Vec<BuiltinSpec>,
}

impl BuiltinRegistry {
    /// 由 spec 表建注册表。
    pub fn new(specs: Vec<BuiltinSpec>) -> Self {
        BuiltinRegistry { specs }
    }
    /// 全表（安装顺序即表序）。
    pub fn specs(&self) -> &[BuiltinSpec] {
        &self.specs
    }
    /// 追加一条 spec（VM 本地 helper 等注册侧扩展）。
    pub fn push(&mut self, spec: BuiltinSpec) {
        self.specs.push(spec);
    }
    /// 拆出 spec 表（跨 crate 组装后重建注册表用）。
    pub fn into_specs(self) -> Vec<BuiltinSpec> {
        self.specs
    }
    /// 按安装目标过滤的 spec 迭代器。
    pub fn by_target(&self, target: BuiltinTarget) -> impl Iterator<Item = &BuiltinSpec> {
        self.specs.iter().filter(move |spec| spec.target == target)
    }
}

static REGISTRY: OnceLock<&'static BuiltinRegistry> = OnceLock::new();

/// 注册进程级内置注册表：首次注册生效，重复注册忽略（各入口注入同一份表）。
pub fn register_builtin_registry(registry: &'static BuiltinRegistry) {
    let _ = REGISTRY.set(registry);
}

/// 读取已注册的内置注册表；未注册时返回 `None`。
pub fn builtin_registry() -> Option<&'static BuiltinRegistry> {
    REGISTRY.get().copied()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn by_target_filters_specs() {
        let fn_ptr = |name: &'static str| name.as_ptr() as *const ();
        let mut registry = BuiltinRegistry::new(vec![
            BuiltinSpec::global_function("parseInt", 2, fn_ptr("parseInt")),
            BuiltinSpec::global_constructor("Object", BuiltinCtorSlot::ObjectConstructor, 1, fn_ptr("Object")),
            BuiltinSpec::object_proto_method("toString", 0, fn_ptr("toString")),
        ]);
        registry.push(BuiltinSpec::global_function("__moduleWaitAll", 0, fn_ptr("waitAll")));
        registry.push(BuiltinSpec::global_constructor(
            "Function",
            BuiltinCtorSlot::FunctionConstructor,
            1,
            fn_ptr("Function"),
        ));
        registry.push(BuiltinSpec::global_constructor(
            "Error",
            BuiltinCtorSlot::ErrorConstructor,
            1,
            fn_ptr("Error"),
        ));
        registry.push(BuiltinSpec::global_constructor(
            "TypeError",
            BuiltinCtorSlot::TypeErrorConstructor,
            1,
            fn_ptr("TypeError"),
        ));
        registry.push(BuiltinSpec::function_proto_method("toSource", 0, fn_ptr("toSource")));
        registry.push(BuiltinSpec::error_proto_method("toSource", 0, fn_ptr("toSource")));
        registry.push(BuiltinSpec::reflect_method("apply", 3, fn_ptr("apply")));
        registry.push(BuiltinSpec::console_method("log", 1, fn_ptr("log")));
        registry.push(BuiltinSpec::shadow_realm_proto_method("evaluate", 1, fn_ptr("evaluate")));
        assert_eq!(registry.by_target(BuiltinTarget::GlobalFunction).count(), 2);
        assert_eq!(registry.by_target(BuiltinTarget::GlobalConstructor).count(), 4);
        assert_eq!(registry.by_target(BuiltinTarget::ObjectProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::FunctionProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ErrorProtoMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ReflectMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ConsoleMethod).count(), 1);
        assert_eq!(registry.by_target(BuiltinTarget::ShadowRealmProtoMethod).count(), 1);
        assert_eq!(registry.specs().len(), 12);
    }
}
