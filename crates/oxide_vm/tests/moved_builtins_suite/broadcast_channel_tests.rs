//! broadcast_channel 迁入测试（原 oxide_runtime_api 单元测，随实现迁 oxide_vm 编译）。

use oxide_builtins_host::broadcast_channel::*;
use oxide_kernel::message_queue;
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::*;
use oxide_types::object::{JsObject, NativeFnPtr};
use oxide_types::value::JsValue;

use oxide_builtins_host::message_value::MessageValue;
use oxide_test262::test262_host::register_host_hook;
use oxide_vm::vm::Vm;
use std::mem;

/// 构造真实通道并把双端移入载荷盒。
fn channel_payload() -> BroadcastChannelInner {
    let (tx, rx) = message_queue::channel::<MessageValue>();
    BroadcastChannelInner {
        name: "test".to_owned(),
        tx,
        rx,
        closed: false,
    }
}

/// 手工构造带载荷盒的 BroadcastChannel 对象（不经 Vm，只验 GC 两自由函数）。
fn channel_object_with_payload(inner: BroadcastChannelInner) -> JsObject {
    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::undefined());
    obj.type_tag = JsObject::OBJ_TYPE_BROADCAST_CHANNEL;
    let payload_ptr = Box::into_raw(Box::new(inner));
    // SAFETY: 载荷盒形态与 native_fn 槽存储约定一致，测试结束前恰好释放一次。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(payload_ptr as *const ()) }));
    obj
}

#[test]
fn size_and_drop_idempotent() {
    let mut obj = channel_object_with_payload(channel_payload());
    let struct_bytes = mem::size_of::<BroadcastChannelInner>() as u64;
    assert_eq!(broadcast_channel_native_size(&obj), struct_bytes);
    // 首次 drop 释放结构体；槽置空后二次 drop 零释放。
    assert_eq!(drop_broadcast_channel_native(&mut obj), struct_bytes);
    assert_eq!(drop_broadcast_channel_native(&mut obj), 0);
}

#[test]
fn channel_roundtrip_through_box() {
    let mut obj = channel_object_with_payload(channel_payload());
    let ptr = broadcast_channel_payload_ptr(&obj).unwrap();
    // SAFETY: 载荷盒测试期间存活。
    unsafe {
        assert!(!(*ptr).closed);
        (*ptr).tx.send(MessageValue::Number(1.0)).unwrap();
        assert!(matches!((*ptr).rx.try_recv().unwrap(), MessageValue::Number(n) if n == 1.0));
    }
    drop_broadcast_channel_native(&mut obj);
}

#[test]
fn payload_ptr_brand_guard() {
    // 非 BroadcastChannel 类型标签（PLAIN）对象取载荷指针恒 None。
    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::undefined());
    let payload_ptr = Box::into_raw(Box::new(channel_payload()));
    // SAFETY: 同 channel_object_with_payload 的载荷盒形态。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(payload_ptr as *const ()) }));
    assert!(broadcast_channel_payload_ptr(&obj).is_none());
    // SAFETY: 测试构造的盒，恰好释放一次。
    unsafe { drop(Box::from_raw(payload_ptr)) };
}

// ---- 端到端行为面（经 Vm 跑脚本，验证构造器与方法绑定）----

/// 编译并执行单脚本，返回 VM 与完成值。
fn eval(source: &str) -> Result<(Vm, JsValue), String> {
    let allocator = oxide_parser::Allocator::default();
    let program = oxide_parser::parse(&allocator, source).map_err(|e| format!("parse: {:?}", e))?;
    let module = oxide_compiler::compiler::Compiler::new()
        .compile(&program)
        .map_err(|e| format!("compile: {e}"))?;
    super::host_init::init_host_once();
    register_host_hook();
    let mut vm = Vm::new();
    vm.set_host_worker_slot(oxide_host::host_worker_slot());
    let result = vm.run(&std::sync::Arc::new(module)).map_err(|e| e.to_string())?;
    Ok((vm, result))
}

/// 跑一段返回布尔的断言脚本，断言为真。
fn assert_script(source: &str) {
    let (_vm, result) = eval(source).unwrap();
    assert!(result.as_bool(), "script failed: {source}");
}

#[test]
fn constructor_shape_and_identity() {
    assert_script(
        r#"
            (function() {
                var ch = new BroadcastChannel("test");
                return (
                    typeof ch === 'object' &&
                    BroadcastChannel.length === 1 &&
                    BroadcastChannel.name === 'BroadcastChannel' &&
                    ch.name === 'test' &&
                    Object.getPrototypeOf(ch).constructor === BroadcastChannel
                );
            })()
            "#,
    );
}

#[test]
fn channel_type_tag_is_broadcast_channel() {
    let (_vm, result) = eval("new BroadcastChannel('test')").unwrap();
    assert!(result.is_object());
    // SAFETY: result 是脚本返回的通道对象，测试期间存活。
    let obj = unsafe { &*result.as_js_object_ptr() };
    assert_eq!(obj.type_tag, JsObject::OBJ_TYPE_BROADCAST_CHANNEL);
}

#[test]
fn channel_onmessage_is_prototype_accessor() {
    // onmessage 是原型访问器属性（非自有属性）：getOwnPropertyDescriptor
    // 返 undefined，原型描述符带 get / set 函数。
    assert_script(
        r#"
            (function() {
                var ch = new BroadcastChannel("test");
                var ownDesc = Object.getOwnPropertyDescriptor(ch, 'onmessage');
                var protoDesc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(ch), 'onmessage');
                return (
                    ownDesc === undefined &&
                    ch.onmessage === null &&
                    protoDesc !== undefined &&
                    typeof protoDesc.get === 'function' &&
                    typeof protoDesc.set === 'function' &&
                    protoDesc.enumerable === false &&
                    protoDesc.configurable === true
                );
            })()
            "#,
    );
}

#[test]
fn basic_broadcast_and_no_self_delivery() {
    // ch2 收到同构对象，ch1 自身不收到（发送方不投递自己）。
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("basic");
                var ch2 = new BroadcastChannel("basic");
                var received2 = null;
                var received1 = null;
                ch1.onmessage = function(e) { received1 = e.data; };
                ch2.onmessage = function(e) { received2 = e.data; };
                ch1.postMessage({a: 1});
                return received2 !== null && received2.a === 1 && received1 === null;
            })()
            "#,
    );
}

#[test]
fn roundtrip_all_cloneable_types() {
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("roundtrip");
                var ch2 = new BroadcastChannel("roundtrip");
                var got = null;
                ch2.onmessage = function(e) { got = e.data; };
                ch1.postMessage({
                    num: 42,
                    neg: -1.5,
                    big: 10n,
                    str: 'hello',
                    bool: true,
                    nil: null,
                    undef: undefined,
                    arr: [1, 2, 3],
                    obj: {x: 1, y: 'z'},
                    map: new Map([['k', 1]]),
                    set: new Set([1, 2]),
                    date: new Date(1700000000000),
                    re: /ab+c/g,
                    err: new Error('boom'),
                    ab: new ArrayBuffer(4)
                });
                if (got.num !== 42 || got.neg !== -1.5 || got.big !== 10n) return false;
                if (got.str !== 'hello' || got.bool !== true || got.nil !== null) return false;
                if (!('undef' in got) || got.undef !== undefined) return false;
                if (got.arr.length !== 3 || got.arr[1] !== 2) return false;
                if (got.obj.x !== 1 || got.obj.y !== 'z') return false;
                if (got.map.get('k') !== 1) return false;
                if (got.set.size !== 2 || !got.set.has(2)) return false;
                if (got.date.getTime() !== 1700000000000) return false;
                if (got.re.source !== 'ab+c' || got.re.flags !== 'g') return false;
                if (got.err.name !== 'Error' || got.err.message !== 'boom') return false;
                if (got.ab.byteLength !== 4) return false;
                return true;
            })()
            "#,
    );
}

#[test]
fn clone_path_keeps_source_alive() {
    // 未列入 transfer 的 ArrayBuffer 走克隆路径：源不 detach。
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("clone");
                var ch2 = new BroadcastChannel("clone");
                var ab = new ArrayBuffer(4);
                var received = null;
                ch2.onmessage = function(e) { received = e.data; };
                ch1.postMessage(ab);
                return ab.byteLength === 4 && received.byteLength === 4 && received !== ab;
            })()
            "#,
    );
}

#[test]
fn data_clone_error_on_function() {
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("clone");
                var ch2 = new BroadcastChannel("clone");
                try {
                    ch1.postMessage(function(){});
                    return false;
                } catch (e) {
                    return e.name === 'DataCloneError';
                }
            })()
            "#,
    );
}

#[test]
fn data_clone_error_on_circular() {
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("clone");
                var ch2 = new BroadcastChannel("clone");
                var a = {};
                a.self = a;
                try {
                    ch1.postMessage(a);
                    return false;
                } catch (e) {
                    return e.name === 'DataCloneError';
                }
            })()
            "#,
    );
}

#[test]
fn data_clone_error_on_shared_array_buffer() {
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("clone");
                var ch2 = new BroadcastChannel("clone");
                try {
                    ch1.postMessage(new SharedArrayBuffer(8));
                    return false;
                } catch (e) {
                    return e.name === 'DataCloneError';
                }
            })()
            "#,
    );
}

#[test]
fn close_semantics() {
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("close");
                var ch2 = new BroadcastChannel("close");
                if (ch1.readyState !== 'open') return false;
                ch1.close();
                if (ch1.readyState !== 'closed') return false;
                // 重复关闭幂等 no-op。
                ch1.close();
                try {
                    ch1.postMessage(1);
                    return false;
                } catch (e) {
                    if (e.name !== 'TypeError') return false;
                }
                // close 后 ch1 不再收到广播（ch2.postMessage 不触发 ch1.onmessage）。
                var received = false;
                ch1.onmessage = function(d) { received = true; };
                ch2.postMessage(1);
                return received === false;
            })()
            "#,
    );
}

#[test]
fn no_handler_silently_drops() {
    // 未设 handler 时 postMessage 不抛错、不派发。
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("nohandler");
                var ch2 = new BroadcastChannel("nohandler");
                ch1.postMessage({a: 1});
                ch1.postMessage('x');
                return ch1.readyState === 'open' && ch2.readyState === 'open';
            })()
            "#,
    );
}

#[test]
fn multi_channel_broadcast() {
    // 三通道同名，ch1.postMessage 触发 ch2 与 ch3 的 onmessage（不触发 ch1）。
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("multi");
                var ch2 = new BroadcastChannel("multi");
                var ch3 = new BroadcastChannel("multi");
                var r1 = null;
                var r2 = null;
                var r3 = null;
                ch1.onmessage = function(e) { r1 = e.data; };
                ch2.onmessage = function(e) { r2 = e.data; };
                ch3.onmessage = function(e) { r3 = e.data; };
                ch1.postMessage({a: 1});
                return r2 !== null && r2.a === 1 && r3 !== null && r3.a === 1 && r1 === null;
            })()
            "#,
    );
}

#[test]
fn different_name_isolation() {
    // 异名通道互不广播。
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("a");
                var ch2 = new BroadcastChannel("b");
                var received = false;
                ch2.onmessage = function(d) { received = true; };
                ch1.postMessage(1);
                return received === false;
            })()
            "#,
    );
}

#[test]
fn gc_prunes_dead_channel_from_registry() {
    // ch2 释放引用（IIFE 局部）加 $262.gc() 强制收集，断言 ch2 被回收
    // （注册表剪枝生效）；ch1 仍存活（用户持有引用）；再 postMessage 不抛错
    // （注册表已无 ch2，广播到空集）。
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("gc");
                var received = false;
                (function() {
                    var ch2 = new BroadcastChannel("gc");
                    ch2.onmessage = function(d) { received = true; };
                })();
                $262.gc();
                ch1.postMessage(2);
                return received === false;
            })()
            "#,
    );
}

#[test]
fn reentry_nested_broadcast_no_deadlock() {
    // handler 内再 postMessage 同通道，嵌套广播不死锁（try_recv 非阻塞）。
    assert_script(
        r#"
            (function() {
                var ch1 = new BroadcastChannel("reentry");
                var ch2 = new BroadcastChannel("reentry");
                var nested = false;
                ch2.onmessage = function(d) {
                    ch2.postMessage("nested");
                    nested = true;
                };
                ch1.postMessage(1);
                return nested === true;
            })()
            "#,
    );
}

#[test]
fn non_construct_form_type_error() {
    assert_script(
        r#"
            (function() {
                try {
                    BroadcastChannel("x");
                    return false;
                } catch (e) {
                    return e.name === 'TypeError';
                }
            })()
            "#,
    );
}

#[test]
fn name_coercion_domstring() {
    // DOMString 强转：非字符串经 ToPrimitive(string hint)，不静默降级。
    assert_script(
        r#"
            (function() {
                var ch = new BroadcastChannel(123);
                if (ch.name !== '123') return false;
                var ch2 = new BroadcastChannel();
                return ch2.name === 'undefined';
            })()
            "#,
    );
}

#[test]
fn non_channel_receiver_type_error() {
    // 对非对象 this 直调 native 入口抛 TypeError。
    let (mut vm, _result) = eval("new BroadcastChannel('x')").unwrap();
    vm.set_reg(0, JsValue::int(1));
    vm.set_reg(1, JsValue::int(42));
    let args = [0u8, 1];
    match broadcast_channel_post_message(&mut vm, &args) {
        NativeResult::Err(e) => {
            assert!(e.is_object());
        }
        _ => panic!("expected TypeError"),
    }
}

#[test]
fn non_channel_object_type_error() {
    // 对象但非 BroadcastChannel（plain 对象）调 postMessage 抛 TypeError。
    let (mut vm, plain) = eval("({})").unwrap();
    vm.set_reg(0, plain);
    vm.set_reg(1, JsValue::int(42));
    let args = [0u8, 1];
    match broadcast_channel_post_message(&mut vm, &args) {
        NativeResult::Err(e) => {
            assert!(e.is_object());
        }
        _ => panic!("expected TypeError"),
    }
}
