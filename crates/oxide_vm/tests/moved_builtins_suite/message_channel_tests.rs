//! message_channel 迁入测试（原 oxide_runtime_api 单元测，随实现迁 oxide_vm 编译）。

use oxide_builtins_host::message_channel::*;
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
fn port_payload() -> MessagePortInner {
    let (peer, rx) = message_queue::channel::<MessageValue>();
    MessagePortInner {
        peer,
        rx,
        peer_port: std::ptr::null_mut(),
        closed: false,
    }
}

/// 手工构造带载荷盒的 MessagePort 对象（不经 Vm，只验 GC 三自由函数）。
fn port_object_with_payload(inner: MessagePortInner) -> JsObject {
    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::undefined());
    obj.type_tag = JsObject::OBJ_TYPE_MESSAGE_PORT;
    let payload_ptr = Box::into_raw(Box::new(inner));
    // SAFETY: 载荷盒形态与 native_fn 槽存储约定一致，测试结束前恰好释放一次。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(payload_ptr as *const ()) }));
    obj
}

#[test]
fn size_and_drop_idempotent() {
    let mut obj = port_object_with_payload(port_payload());
    let struct_bytes = mem::size_of::<MessagePortInner>() as u64;
    assert_eq!(message_port_native_size(&obj), struct_bytes);
    // 首次 drop 释放结构体；槽置空后二次 drop 零释放。
    assert_eq!(drop_message_port_native(&mut obj), struct_bytes);
    assert_eq!(drop_message_port_native(&mut obj), 0);
}

#[test]
fn edges_peer_port_null_and_present() {
    let mut obj = port_object_with_payload(port_payload());
    // peer_port 空窗口（构造期回填之前）：边函数返回零条边。
    assert!(message_port_native_edges(&obj).is_empty());

    // 回填对端端口边：一条对象边。
    let peer = Box::leak(Box::new(JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::undefined())));
    peer.type_tag = JsObject::OBJ_TYPE_MESSAGE_PORT;
    let ptr = message_port_payload_ptr(&obj).unwrap();
    // SAFETY: peer 是测试局部对象，测试期间存活，边只读不搬移。
    unsafe { (*ptr).peer_port = peer as *mut JsObject };
    let edges = message_port_native_edges(&obj);
    assert_eq!(edges.len(), 1);
    assert!(edges[0].is_object());
    // 对端对象是测试局部泄漏，不随端口 drop 释放（裸指针无 drop）。
    drop_message_port_native(&mut obj);
}

#[test]
fn channel_roundtrip_through_box() {
    let mut obj = port_object_with_payload(port_payload());
    let ptr = message_port_payload_ptr(&obj).unwrap();
    // SAFETY: 载荷盒测试期间存活。
    unsafe {
        assert!(!(*ptr).closed);
        (*ptr).peer.send(MessageValue::Number(1.0)).unwrap();
        assert!(matches!((*ptr).rx.try_recv().unwrap(), MessageValue::Number(n) if n == 1.0));
    }
    drop_message_port_native(&mut obj);
}

#[test]
fn payload_ptr_brand_guard() {
    // 非 MessagePort 类型标签（PLAIN）对象取载荷指针恒 None。
    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, JsValue::undefined());
    let payload_ptr = Box::into_raw(Box::new(port_payload()));
    // SAFETY: 同 port_object_with_payload 的载荷盒形态。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(payload_ptr as *const ()) }));
    assert!(message_port_payload_ptr(&obj).is_none());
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
                var ch = new MessageChannel();
                return (
                    typeof ch.port1 === 'object' &&
                    typeof ch.port2 === 'object' &&
                    ch.port1 !== ch.port2 &&
                    MessageChannel.length === 0 &&
                    MessageChannel.name === 'MessageChannel' &&
                    Object.getPrototypeOf(ch.port1).constructor === MessageChannel
                );
            })()
            "#,
    );
}

#[test]
fn port_type_tag_is_message_port() {
    let (_vm, result) = eval("new MessageChannel().port1").unwrap();
    assert!(result.is_object());
    // SAFETY: result 是脚本返回的端口对象，测试期间存活。
    let obj = unsafe { &*result.as_js_object_ptr() };
    assert_eq!(obj.type_tag, JsObject::OBJ_TYPE_MESSAGE_PORT);
}

#[test]
fn port_onmessage_is_prototype_accessor() {
    // onmessage 是原型访问器属性（非自有属性）：getOwnPropertyDescriptor
    // 返 undefined，原型描述符带 get / set 函数。
    assert_script(
        r#"
            (function() {
                var ch = new MessageChannel();
                var p = ch.port1;
                var ownDesc = Object.getOwnPropertyDescriptor(p, 'onmessage');
                var protoDesc = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(p), 'onmessage');
                return (
                    ownDesc === undefined &&
                    p.onmessage === null &&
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
fn basic_delivery_object() {
    // handler 收到 MessageEvent，消息值经 e.data 访问。
    assert_script(
        r#"
            (function() {
                var ch = new MessageChannel();
                var received = null;
                ch.port2.onmessage = function(e) { received = e.data; };
                ch.port1.postMessage({a: 1});
                return received !== null && received.a === 1;
            })()
            "#,
    );
}

#[test]
fn roundtrip_all_cloneable_types() {
    assert_script(
        r#"
            (function() {
                var ch = new MessageChannel();
                var got = null;
                ch.port2.onmessage = function(e) { got = e.data; };
                ch.port1.postMessage({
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
                    err: new Error('boom')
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
                return true;
            })()
            "#,
    );
}

#[test]
fn transfer_detaches_source() {
    assert_script(
        r#"
            (function() {
                var ch = new MessageChannel();
                var ab = new ArrayBuffer(8);
                var received = null;
                ch.port2.onmessage = function(e) { received = e.data; };
                ch.port1.postMessage(ab, [ab]);
                return ab.byteLength === 0 && received.byteLength === 8;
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
                var ch = new MessageChannel();
                var ab = new ArrayBuffer(4);
                var received = null;
                ch.port2.onmessage = function(e) { received = e.data; };
                ch.port1.postMessage(ab);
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
                var ch = new MessageChannel();
                try {
                    ch.port1.postMessage(function(){});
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
                var ch = new MessageChannel();
                var a = {};
                a.self = a;
                try {
                    ch.port1.postMessage(a);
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
                var ch = new MessageChannel();
                try {
                    ch.port1.postMessage(new SharedArrayBuffer(8));
                    return false;
                } catch (e) {
                    return e.name === 'DataCloneError';
                }
            })()
            "#,
    );
}

#[test]
fn transfer_violation_is_data_clone_error() {
    // 非 AB 元素与重复元素均报 DataCloneError（与 structuredClone 口径统一）。
    assert_script(
        r#"
            (function() {
                var ch = new MessageChannel();
                var ab = new ArrayBuffer(4);
                try {
                    ch.port1.postMessage(1, [ab, 'not-a-buffer']);
                    return false;
                } catch (e) {
                    if (e.name !== 'DataCloneError') return false;
                }
                try {
                    ch.port1.postMessage(1, [ab, ab]);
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
                var ch = new MessageChannel();
                var p = ch.port1;
                if (p.readyState !== 'open') return false;
                p.close();
                if (p.readyState !== 'closed') return false;
                // 重复关闭幂等 no-op。
                p.close();
                try {
                    p.postMessage(1);
                    return false;
                } catch (e) {
                    return e.name === 'TypeError';
                }
            })()
            "#,
    );
}

#[test]
fn start_is_noop() {
    assert_script(
        r#"
            (function() {
                var ch = new MessageChannel();
                ch.port1.start();
                ch.port2.start();
                return ch.port1.readyState === 'open' && ch.port2.readyState === 'open';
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
                var ch = new MessageChannel();
                ch.port1.postMessage({a: 1});
                ch.port1.postMessage('x');
                return ch.port1.readyState === 'open';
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
                    MessageChannel();
                    return false;
                } catch (e) {
                    return e.name === 'TypeError';
                }
            })()
            "#,
    );
}

#[test]
fn non_port_receiver_type_error() {
    // 对非对象 this 直调 native 入口抛 TypeError。
    let (mut vm, _result) = eval("new MessageChannel()").unwrap();
    vm.set_reg(0, JsValue::int(1));
    vm.set_reg(1, JsValue::int(42));
    let args = [0u8, 1];
    match message_port_post_message(&mut vm, &args) {
        NativeResult::Err(e) => {
            assert!(e.is_object());
        }
        _ => panic!("expected TypeError"),
    }
}

#[test]
fn non_port_object_type_error() {
    // 对象但非 MessagePort（plain 对象）调 postMessage 抛 TypeError。
    let (mut vm, plain) = eval("({})").unwrap();
    vm.set_reg(0, plain);
    vm.set_reg(1, JsValue::int(42));
    let args = [0u8, 1];
    match message_port_post_message(&mut vm, &args) {
        NativeResult::Err(e) => {
            assert!(e.is_object());
        }
        _ => panic!("expected TypeError"),
    }
}

#[test]
fn gc_edge_keeps_peer_alive() {
    // 仅持 port1 时 port2 不被回收：双向 GC 边保活对端，
    // 强制收集后对端 handler 仍可触发。
    assert_script(
        r#"
            (function() {
                var ch = new MessageChannel();
                var p1 = ch.port1;
                var received = null;
                (function() {
                    var p2 = ch.port2;
                    p2.onmessage = function(e) { received = e.data; };
                })();
                $262.gc();
                p1.postMessage({x: 42});
                return received !== null && received.x === 42;
            })()
            "#,
    );
}
