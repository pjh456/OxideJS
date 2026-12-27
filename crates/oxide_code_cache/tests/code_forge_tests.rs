//! CodeForge LRU 缓存单测：命中共享、LRU 逐出与容量上限。
//!
//! 只走 pub API（new/insert/get/get_or_insert_with/len）。

use std::num::NonZeroUsize;
use std::sync::Arc;

use oxide_bytecode::CompiledModule;
use oxide_code_cache::CodeForge;

fn forge(capacity: usize) -> CodeForge {
    CodeForge::new(NonZeroUsize::new(capacity).unwrap())
}

#[test]
fn cache_returns_same_arc_for_same_hash() {
    let forge = forge(16);
    let first = forge.insert(1, CompiledModule::new());
    let second = forge
        .get_or_insert_with::<_, String>(1, || Ok(CompiledModule::new()))
        .expect("cache hit");

    assert!(Arc::ptr_eq(&first, &second));
}

#[test]
fn cache_misses_for_different_hashes() {
    let forge = forge(16);
    let first = forge.insert(1, CompiledModule::new());
    let second = forge.insert(2, CompiledModule::new());

    assert!(!Arc::ptr_eq(&first, &second));
}

#[test]
fn lru_eviction_enforces_cap() {
    let forge = forge(2);
    forge.insert(1, CompiledModule::new());
    forge.insert(2, CompiledModule::new());
    forge.insert(3, CompiledModule::new());

    assert_eq!(forge.len(), 2);
    assert!(forge.get(1).is_none());
    assert!(forge.get(2).is_some());
    assert!(forge.get(3).is_some());
}

#[test]
fn lru_eviction_evicts_least_recently_used() {
    let forge = forge(3);
    forge.insert(1, CompiledModule::new());
    forge.insert(2, CompiledModule::new());
    forge.insert(3, CompiledModule::new());

    // 触碰键 1，使键 2 成为最久未使用条目。
    assert!(forge.get(1).is_some());
    forge.insert(4, CompiledModule::new());

    assert!(forge.get(1).is_some());
    assert!(forge.get(2).is_none());
    assert!(forge.get(3).is_some());
    assert!(forge.get(4).is_some());
}

#[test]
fn len_never_exceeds_cap_under_many_distinct_inserts() {
    let forge = forge(10);
    for hash in 0..100 {
        forge.insert(hash, CompiledModule::new());
    }
    assert_eq!(forge.len(), 10);
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "structural hash collision"))]
fn cache_hit_debug_verifies_bytecode() {
    let forge = forge(16);
    let mut m1 = CompiledModule::new();
    m1.bytecode = Arc::from(vec![1, 2, 3]);
    forge.insert(42, m1);
    let _ = forge
        .get_or_insert_with::<_, String>(42, || {
            let mut m = CompiledModule::new();
            m.bytecode = Arc::from(vec![4, 5, 6]);
            Ok(m)
        })
        .unwrap();
}

/// 构造带指定字节码的子模块（嵌套函数体夹具）。
fn submodule(bytecode: Vec<u32>) -> CompiledModule {
    let mut m = CompiledModule::new();
    m.bytecode = Arc::from(bytecode);
    m
}

#[test]
fn cache_hit_debug_verifies_nested_submodules_identical() {
    let forge = forge(16);
    let mut m1 = CompiledModule::new();
    m1.bytecode = Arc::from(vec![1, 2, 3]);
    m1.sub_modules = vec![Arc::new(submodule(vec![4, 5, 6]))];
    let cached = forge.insert(7, m1);
    let result = forge
        .get_or_insert_with::<_, String>(7, || {
            let mut m = CompiledModule::new();
            m.bytecode = Arc::from(vec![1, 2, 3]);
            m.sub_modules = vec![Arc::new(submodule(vec![4, 5, 6]))];
            Ok(m)
        })
        .unwrap();
    assert!(Arc::ptr_eq(&cached, &result));
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "structural hash collision"))]
fn cache_hit_debug_verifies_nested_submodule_differs() {
    let forge = forge(16);
    let mut m1 = CompiledModule::new();
    m1.bytecode = Arc::from(vec![1, 2, 3]);
    m1.sub_modules = vec![Arc::new(submodule(vec![4, 5, 6]))];
    forge.insert(8, m1);
    let _ = forge
        .get_or_insert_with::<_, String>(8, || {
            let mut m = CompiledModule::new();
            m.bytecode = Arc::from(vec![1, 2, 3]);
            m.sub_modules = vec![Arc::new(submodule(vec![7, 8, 9]))];
            Ok(m)
        })
        .unwrap();
}

#[test]
#[cfg_attr(debug_assertions, should_panic(expected = "structural hash collision"))]
fn cache_hit_debug_verifies_top_level_differs_keeps_prefix() {
    let forge = forge(16);
    let mut m1 = CompiledModule::new();
    m1.bytecode = Arc::from(vec![1, 2, 3]);
    m1.sub_modules = vec![Arc::new(submodule(vec![4, 5, 6]))];
    forge.insert(9, m1);
    let _ = forge
        .get_or_insert_with::<_, String>(9, || {
            let mut m = CompiledModule::new();
            m.bytecode = Arc::from(vec![9, 8, 7]);
            m.sub_modules = vec![Arc::new(submodule(vec![4, 5, 6]))];
            Ok(m)
        })
        .unwrap();
}

#[test]
fn cache_hit_returns_cached_not_recompiled() {
    let forge = forge(16);
    let mut m = CompiledModule::new();
    m.bytecode = Arc::from(vec![1, 2, 3]);
    let cached = forge.insert(99, m);
    let result = forge
        .get_or_insert_with::<_, String>(99, || {
            let mut m = CompiledModule::new();
            m.bytecode = Arc::from(vec![1, 2, 3]);
            Ok(m)
        })
        .unwrap();
    assert!(Arc::ptr_eq(&cached, &result));
}

/// 解构形态（数组/对象）的判别符必须计入精确键：同形不同形态的两份脚本
/// 不得撞进同一缓存槽。
fn compiled_hash(source: &str) -> u64 {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).expect("parse failed");
    oxide_compiler::compiler::compiled_module_hash(&program)
}

#[test]
fn destructuring_array_vs_object_pattern_distinct_keys() {
    // 空数组模式与空对象模式结构同形（均无元素/属性），但字节码不同：
    // 修复前两者哈希相同，缓存命中复用错误字节码。
    assert_ne!(
        compiled_hash("var [] = [1, 2]"),
        compiled_hash("var {} = [1, 2]"),
        "empty array vs empty object pattern must produce different cache keys"
    );
    // 赋值目标侧同形：空数组赋值目标与空对象赋值目标须异键。
    assert_ne!(
        compiled_hash("0, [] = [1, 2]"),
        compiled_hash("0, {} = [1, 2]"),
        "empty array vs empty object assignment target must produce different cache keys"
    );
    // 非空同形：两元素数组模式与两属性对象模式须异键。
    assert_ne!(
        compiled_hash("var [a, b] = [1, 2]"),
        compiled_hash("var {a, b} = [1, 2]"),
        "two-element array vs two-property object pattern must produce different cache keys"
    );
}
