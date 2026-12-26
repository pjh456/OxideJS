//! OxideJS 集合族内置实现：Map、Set、WeakMap、WeakSet 构造器、原型方法与
//! native 载荷盒接线函数族。存储结构常驻 `oxide_runtime_api`：`MapInner`
//! 在 `map` 模块、`SetKey`/`SetInner` 在 `set` 模块（runtime_api 的
//! structured_clone、message_value 与 iterator 反向取用，防依赖环），
//! 本 crate 经显式路径取用。

/// 弱引用族 size 自由函数：品牌判型 → 取盒指针 → 盒本体加桶容量按条目尺寸核算。
macro_rules! weak_native_size {
    ($name:ident, $brand:ident, $inner_of:ident, $inner:ty, $entry:ty, $cap:ident) => {
        pub fn $name(obj: &JsObject) -> u64 {
            if !obj.$brand() {
                return 0;
            }
            let inner = $inner_of(obj);
            if inner.is_null() {
                return 0;
            }
            unsafe {
                let inner = &*inner;
                (std::mem::size_of::<$inner>() + inner.$cap.capacity() * std::mem::size_of::<$entry>()) as u64
            }
        }
    };
}

/// 弱引用族 drop 自由函数：size 判零 → native_data 取盒 → `Box::from_raw` 释放
/// 一次 → 置空保证幂等。
macro_rules! weak_native_drop {
    ($name:ident, $size_fn:ident, $inner:ty) => {
        pub fn $name(obj: &mut JsObject) -> u64 {
            let bytes = $size_fn(obj);
            if bytes == 0 {
                return 0;
            }
            let inner = obj.native_data() as *mut $inner;
            // SAFETY: inner 非空（$size_fn 已验证），Box::from_raw 恰好释放一次。
            unsafe {
                drop(Box::from_raw(inner));
            }
            obj.set_native_data(std::ptr::null_mut());
            bytes
        }
    };
}

pub mod map;
pub mod set;
pub mod weak_map;
pub mod weak_set;
