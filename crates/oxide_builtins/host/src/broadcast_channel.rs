//! BroadcastChannel 行为面：`new BroadcastChannel(name)` 构造器（建通道对象并
//! 登记 per-realm 注册表）、`postMessage` 原型方法（向同名全部其他通道同步
//! 广播交付）、`close`（注销并关闭）、`onmessage` / `onmessageerror` /
//! `onerror` 原型访问器属性（经 dispatchEvent 交付 MessageEvent）与 `name` /
//! `readyState` 原型 getter。
//!
//! 通道载荷盒（mpsc 对与通道名）存于对象 `native_fn` 槽，向 GC 家族表暴露
//! size/drop 两自由函数。

use std::collections::HashSet;
use std::mem;

use oxide_kernel::message_queue;
use oxide_kernel::shape_forge::EMPTY_SHAPE_ID;
use oxide_runtime_api::{to_string_full, NativeResult, ProtoKind, VmHost};
use oxide_types::object::{JsObject, NativeFnPtr};
use oxide_types::value::JsValue;

use crate::message_value::{detach_message, rehydrate_message, MessageValue};

/// BroadcastChannel 载荷盒：存于对象 `native_fn` 槽（`Box::into_raw`，realm
/// 局部单线程）。`name` 是通道名（Rust `String`，注册表键），`tx` 是本通道的
/// mpsc 发送端（`Send`），`rx` 是配对的 mpsc 接收端（`!Send`，realm 局部），
/// `closed` 是关闭标志。`tx` 与 `rx` 是 `channel()` 配对，`tx.send(v)` 写入本
/// 通道 `rx`。
pub struct BroadcastChannelInner {
    pub name: String,
    pub tx: message_queue::Sender<MessageValue>,
    pub rx: message_queue::Receiver<MessageValue>,
    pub closed: bool,
}

/// 取载荷盒指针：仅 BroadcastChannel 标签对象返回 `Some`，其余标签返回 `None`。
pub fn broadcast_channel_payload_ptr(obj: &JsObject) -> Option<*mut BroadcastChannelInner> {
    if !obj.is_broadcast_channel() {
        return None;
    }
    obj.native_fn().map(|ptr| ptr.as_ptr() as *mut BroadcastChannelInner)
}

/// 只读核算 BroadcastChannel 载荷盒字节（不释放）。
///
/// mpsc 内部缓冲在 Arc 通道内、盒不可寻址，不计入（有界轻微少计，只推迟
/// GC 触发，不影响触发正确性）。
pub fn broadcast_channel_native_size(obj: &JsObject) -> u64 {
    let Some(ptr) = broadcast_channel_payload_ptr(obj) else {
        return 0;
    };
    if ptr.is_null() {
        return 0;
    }
    mem::size_of::<BroadcastChannelInner>() as u64
}

/// 释放 BroadcastChannel 载荷盒（`Box<BroadcastChannelInner>`），返回释放字节数。
///
/// 盒 drop 时发送端与接收端各减一次 mpsc 引用计数，`name` String 随盒释放。
/// 槽置空保证重复调用零释放（幂等）。
pub fn drop_broadcast_channel_native(obj: &mut JsObject) -> u64 {
    let bytes = broadcast_channel_native_size(obj);
    if bytes == 0 {
        return 0;
    }
    let Some(ptr) = broadcast_channel_payload_ptr(obj) else {
        return 0;
    };
    // SAFETY: ptr 非空（broadcast_channel_native_size 已验证），Box::from_raw 恰好释放一次。
    unsafe { drop(Box::from_raw(ptr)) };
    obj.set_native_fn(None);
    bytes
}

/// BroadcastChannel 构造器：建通道对象（载荷盒）并登记 per-realm 注册表，
/// 返回通道对象。
///
/// # 步骤
/// 1. 非构造形态（`!constructing_native`）抛 TypeError（HTML 规范只有
///    [[Construct]]，无 [[Call]]）
/// 2. `name` 实参经 `to_string_full` 强转 Rust `String`（DOMString 语义：非
///    字符串经 ToPrimitive(string hint)，Symbol 抛 TypeError，不静默降级）
/// 3. 建 mpsc 通道（载荷类型 `MessageValue`），建通道对象（proto =
///    %BroadcastChannel.prototype%，载荷盒入 native_fn 槽）
/// 4. 登记通道对象进 per-realm 注册表（弱引用）
///
/// onmessage / onmessageerror / onerror 不在对象上建自有属性（改
/// BroadcastChannel.prototype 访问器属性）。
///
/// # 副作用
/// - 通道对象经 `alloc_object` 入对象表即成 GC 根；
/// - 注册表条目为弱引用，不保活通道（GC sweep 剪枝）。
///
/// # 注意事项
/// - 通道固定挂 %BroadcastChannel.prototype%，不读 new.target；
/// - 构造器不占 BuiltinWorld P 字段（绑定层就地填充占位）。
pub fn broadcast_channel_constructor<H: VmHost + crate::host::HostEventTarget>(
    vm: &mut H, args: &[u8],
) -> NativeResult {
    if !vm.constructing_native() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "BroadcastChannel constructor requires new",
        ));
    }

    let name_val = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let name = match to_string_full(name_val, vm) {
        Ok(s) => s,
        Err(e) => {
            if let Some(exc) = vm.take_uncaught_value() {
                return NativeResult::Err(exc);
            }
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, &e.to_string()));
        }
    };

    let (tx, rx) = message_queue::channel::<MessageValue>();
    let proto_val = JsValue::from_js_object(vm.builtin_proto(ProtoKind::BroadcastChannelProto));
    let mut obj = JsObject::new_empty(EMPTY_SHAPE_ID, proto_val);
    obj.type_tag = JsObject::OBJ_TYPE_BROADCAST_CHANNEL;
    let inner = Box::into_raw(Box::new(BroadcastChannelInner { name, tx, rx, closed: false }));
    // SAFETY: 通道对象不可调用，native_fn 存不透明 `Box<BroadcastChannelInner>` 指针，
    // 与 ArrayBuffer / RegExp 的类型化存储模式一致。
    obj.set_native_fn(Some(unsafe { NativeFnPtr::from_raw(inner as *const ()) }));
    let ptr = vm.alloc_object(obj);

    // onmessage / onmessageerror / onerror 不在对象上建自有属性：改
    // BroadcastChannel.prototype 访问器属性（getter 读注册表属性条目、setter 写），
    // 经既有 dispatchEvent 路径交付。

    // 登记 per-realm 注册表（弱引用，不保活通道）。
    // SAFETY: 盒内 name 字段本函数所有，借用短命、不跨 JS 调用。
    let name_str = unsafe { &(*inner).name };
    vm.bc_register(name_str, ptr);

    NativeResult::Ok(JsValue::from_js_object(ptr))
}

/// BroadcastChannel.postMessage(message)：detach 消息、向同名全部其他通道
/// 同步广播交付。
///
/// # 步骤
/// 1. this 须为 BroadcastChannel，closed 则 TypeError
/// 2. `detach_message` 产 `MessageValue`（空 transfer 集，ArrayBuffer 一律克隆；
///    失败原值透传）
/// 3. 发送阶段（无用户调用、无 GC）：查注册表全部同名通道（排除自身），逐条
///    入队对端 mpsc
/// 4. 交付阶段（用户调用、可触发 GC）：逐通道排空队列并触发其 onmessage；
///    每个 drain 前重新校验存活（GC sweep 已剪枝死通道）
///
/// # 边界与前提
/// - 源对象由调用方寄存器保活；
/// - 不广播给自己（`peer_ptr == this_ptr` 跳过）；
/// - 同步重入：handler 内再 postMessage 同通道则嵌套广播（try_recv 非阻塞，无死锁）。
pub fn broadcast_channel_post_message<H: VmHost + crate::host::HostEventTarget>(
    vm: &mut H, args: &[u8],
) -> NativeResult {
    let this_val = vm.reg(args[0]);
    if !this_val.is_object() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "postMessage called on a non-object",
        ));
    }
    let this_ptr = this_val.as_js_object_ptr();
    // SAFETY: is_object 保证非空指针；对象在 native 执行期间被根保持、不被回收。
    let this_obj = unsafe { &*this_ptr };
    let Some(inner_ptr) = broadcast_channel_payload_ptr(this_obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "postMessage called on a non-BroadcastChannel",
        ));
    };
    // SAFETY: inner_ptr 经 broadcast_channel_payload_ptr 校验为存活载荷盒；标量读取
    // 短命，不跨 JS 调用。
    if unsafe { (*inner_ptr).closed } {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "channel is closed"));
    }

    let message = if args.len() > 1 { vm.reg(args[1]) } else { JsValue::undefined() };
    let empty_transfer = HashSet::new();
    let mv = match detach_message(vm, message, &empty_transfer) {
        Ok(m) => m,
        Err(e) => return NativeResult::Err(e),
    };

    // SAFETY: 同 inner_ptr 校验；盒内 name 字段本函数所有，借用短命、不跨 JS 调用。
    let name = unsafe { &(*inner_ptr).name };

    // 发送阶段：无用户调用、无 GC，peers 指针全部有效。
    let peers = vm.bc_lookup(name);
    for peer_ptr in &peers {
        if *peer_ptr == this_ptr {
            continue;
        }
        // SAFETY: peer_ptr 来自注册表登记，native 执行期间有效。
        let peer_obj = unsafe { &**peer_ptr };
        let Some(peer_inner) = broadcast_channel_payload_ptr(peer_obj) else {
            continue;
        };
        // SAFETY: 对端 rx 由对端载荷盒保活，对端存活则接收端存活，SendError 理论
        // 不达（防御性报 TypeError）。
        if unsafe { (*peer_inner).tx.send(mv.clone()) }.is_err() {
            return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "peer channel is gone"));
        }
    }

    // 交付阶段：用户调用、可触发 GC；每个 drain 前重新校验存活（GC sweep 已
    // 剪枝死通道），校验通过即该通道在最后一次 sweep 被标记存活、对象仍分配。
    for peer_ptr in &peers {
        if *peer_ptr == this_ptr {
            continue;
        }
        if !vm.bc_lookup(name).contains(peer_ptr) {
            continue;
        }
        if let Err(e) = drain_channel(vm, *peer_ptr) {
            return NativeResult::Err(e);
        }
    }
    NativeResult::Ok(JsValue::undefined())
}

/// 排空一个通道的队列：逐条 rehydrate 建 MessageEvent 并经 `dispatchEvent`
/// 交付到该通道（注册表查监听器，addEventListener 与属性 handler 同权）。
///
/// # 步骤
/// 1. 读通道载荷盒（通道必存活——调用前已校验），盒缺失防御性返回 Ok
/// 2. try_recv 循环：Empty / Disconnected 退出；`rehydrate_message` 得 data；
///    建真实 MessageEvent（data + type "message"，ports 空数组）
/// 3. 经 `dispatchEvent` 交付（this = 通道，实参 = 事件）；监听器异常原值
///    透传（返回 Err 结束 drain）；无监听器时 no-op
///
/// # 边界与前提
/// - rehydrate 新对象与事件盒经 `alloc_object` 入对象表即成根，交付后无引用自然回收；
/// - 同步重入：handler 内再 postMessage 同通道则嵌套 drain（try_recv 非阻塞，无死锁）；
/// - messageerror 交付路径为前向钩子（rehydrate 当前不可失败，触发点不可达）。
fn drain_channel<H: VmHost + crate::host::HostEventTarget>(vm: &mut H, channel: *mut JsObject) -> Result<(), JsValue> {
    // SAFETY: channel 是有效通道对象（调用前已校验存活）。
    let channel_obj = unsafe { &*channel };
    let Some(inner_ptr) = broadcast_channel_payload_ptr(channel_obj) else {
        return Ok(());
    };
    let channel_val = JsValue::from_js_object(channel);
    // SAFETY: inner_ptr 是有效载荷盒，rx 的 try_recv 非阻塞、不跨 JS 调用。
    while let Ok(mv) = unsafe { (*inner_ptr).rx.try_recv() } {
        let data = rehydrate_message(vm, &mv);
        // 建真实 MessageEvent（data + type "message"，ports 空数组）。
        let event_ptr = crate::event::create_message_event_box(vm, data, "message");
        let event_val = JsValue::from_js_object(event_ptr);
        // 经 dispatchEvent 交付（注册表查监听器，addEventListener 与属性 handler 同权）。
        vm.set_reg(0, channel_val);
        vm.set_reg(1, event_val);
        match crate::event_target::event_target_dispatch_event(vm, &[0, 1]) {
            NativeResult::Ok(_) => {}
            NativeResult::Err(e) => return Err(e),
            NativeResult::TailCall { .. } => {}
        }
    }
    Ok(())
}

/// BroadcastChannel.close()：置 closed 标志并从 per-realm 注册表注销
/// （幂等，重复关闭 no-op）。
///
/// # 边界
/// - this 须为 BroadcastChannel；
/// - 不拆 tx/rx 环（两端口自然共亡）。
pub fn broadcast_channel_close<H: VmHost + crate::host::HostEventTarget>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(args[0]);
    if !this_val.is_object() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "close called on a non-object"));
    }
    let this_ptr = this_val.as_js_object_ptr();
    // SAFETY: is_object 保证非空指针；对象在 native 执行期间被根保持、不被回收。
    let this_obj = unsafe { &*this_ptr };
    let Some(inner_ptr) = broadcast_channel_payload_ptr(this_obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "close called on a non-BroadcastChannel",
        ));
    };
    // SAFETY: inner_ptr 是有效载荷盒，标志写短命、不跨 JS 调用。
    unsafe { (*inner_ptr).closed = true };
    // 注册表注销（幂等，重复关闭不报错）。
    // SAFETY: 盒内 name 字段本函数所有，借用短命、不跨 JS 调用。
    let name = unsafe { &(*inner_ptr).name };
    vm.bc_unregister(name, this_ptr);
    NativeResult::Ok(JsValue::undefined())
}

/// BroadcastChannel.name：读通道名字段返 JS 字符串。
pub fn broadcast_channel_name<H: VmHost + crate::host::HostEventTarget>(vm: &mut H, args: &[u8]) -> NativeResult {
    let this_val = vm.reg(args[0]);
    if !this_val.is_object() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "name called on a non-object"));
    }
    let this_ptr = this_val.as_js_object_ptr();
    // SAFETY: is_object 保证非空指针；对象在 native 执行期间被根保持、不被回收。
    let this_obj = unsafe { &*this_ptr };
    let Some(inner_ptr) = broadcast_channel_payload_ptr(this_obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "name called on a non-BroadcastChannel",
        ));
    };
    // SAFETY: inner_ptr 是有效载荷盒，name 字段读短命、不跨 JS 调用。
    let name = unsafe { (*inner_ptr).name.clone() };
    NativeResult::Ok(vm.new_string_owned(name))
}

/// BroadcastChannel.readyState：读 closed 标志返 "open" / "closed"。
pub fn broadcast_channel_ready_state<H: VmHost + crate::host::HostEventTarget>(
    vm: &mut H, args: &[u8],
) -> NativeResult {
    let this_val = vm.reg(args[0]);
    if !this_val.is_object() {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(vm, "readyState called on a non-object"));
    }
    let this_ptr = this_val.as_js_object_ptr();
    // SAFETY: is_object 保证非空指针；对象在 native 执行期间被根保持、不被回收。
    let this_obj = unsafe { &*this_ptr };
    let Some(inner_ptr) = broadcast_channel_payload_ptr(this_obj) else {
        return NativeResult::Err(oxide_runtime_api::error::create_type_error(
            vm,
            "readyState called on a non-BroadcastChannel",
        ));
    };
    // SAFETY: inner_ptr 是有效载荷盒，标志读短命、不跨 JS 调用。
    let closed = unsafe { (*inner_ptr).closed };
    NativeResult::Ok(vm.new_string(if closed { "closed" } else { "open" }))
}
