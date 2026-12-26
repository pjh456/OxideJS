use oxide_forge::shape_forge::EMPTY_SHAPE_ID;
use oxide_forge::{KernelConfig, KernelCore};
use oxide_log::{Level, SUBSYSTEM_COUNT};

#[test]
fn test_kernel_new() {
    let core = KernelCore::new(KernelConfig::minimal());
    let (i1, _) = core.perm_interner().intern("test");
    let (i2, _) = core.perm_interner().intern("test");
    assert_eq!(i1, i2);
}

#[test]
fn test_kernel_shape_forge() {
    let core = KernelCore::new(KernelConfig::minimal());
    assert!(core.shape_forge().get_shape(EMPTY_SHAPE_ID).is_some());
}

#[test]
fn test_kernel_string_forge() {
    let core = KernelCore::new(KernelConfig::minimal());
    let (i1, _) = core.perm_interner().intern("hello");
    let (i2, _) = core.perm_interner().intern("hello");
    assert_eq!(i1, i2);
}

#[test]
fn test_kernel_config_presets() {
    assert_eq!(KernelConfig::minimal().max_pool_size, Some(8));
    assert_eq!(KernelConfig::standard().max_pool_size, Some(32));
    assert_eq!(KernelConfig::minimal().max_steps, None);
    assert_eq!(KernelConfig::standard().max_steps, None);
    assert_eq!(KernelConfig::full().max_steps, None);
    assert_eq!(KernelConfig::minimal().log_levels, [Level::Off; SUBSYSTEM_COUNT]);
    assert_eq!(KernelConfig::full().max_pool_size, None);
}

#[test]
fn should_rebuild_perm_default_off() {
    // 预设默认 None = 无阈值：任意键数下永不触发，默认配置行为与无旋钮时一致。
    let core = KernelCore::new(KernelConfig::minimal());
    for i in 0..10 {
        core.perm_interner().intern(&format!("key{i}"));
    }
    assert_eq!(core.should_rebuild_perm(), None);
}

#[test]
fn should_rebuild_perm_exceeds_threshold() {
    let mut config = KernelConfig::minimal();
    config.perm_interner_max_entries = Some(2);
    let core = KernelCore::new(config);
    core.perm_interner().intern("a");
    core.perm_interner().intern("b");
    // 恰在阈值不触发（超阈值，非达到）。
    assert_eq!(core.should_rebuild_perm(), None);
    core.perm_interner().intern("c");
    // 建议上限 = 阈值取 2 的幂后加倍：2 -> 4。
    assert_eq!(core.should_rebuild_perm(), Some(4));
}

#[test]
fn should_rebuild_perm_below_threshold() {
    let mut config = KernelConfig::minimal();
    config.perm_interner_max_entries = Some(100);
    let core = KernelCore::new(config);
    core.perm_interner().intern("a");
    core.perm_interner().intern("b");
    assert_eq!(core.should_rebuild_perm(), None);
}
