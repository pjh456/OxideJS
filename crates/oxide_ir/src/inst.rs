//! IR 指令结构 + 构造 API。
//!
//! `ext` 内部是裸 u32（lowering 直拼字节码扩展字）。扩展字的**数量与语义值编码**
//! 全部由 `inst_*` 构造 API 保证——emit 代码不直接触碰 `ext` 字段。
//! 寄存器 def/use 契约与副作用判定在 `contract` 模块（`impl Inst`，DCE/liveness 共用）。

use oxide_bytecode::opcode::{OpCode, IC_EXT_WORDS, STORE_GLOBAL_LEX_CONST_BIT, STORE_GLOBAL_LEX_UNINIT_BIT};
use smallvec::SmallVec;

use crate::operand::{LabelId, Operand};

/// IR 指令：opcode + 三个操作数槽（rd/a/b）+ 扩展字 `ext`。
/// `ext` 内部是裸 u32，其数量与语义值编码由下方 `inst_*` 构造 API 保证。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inst {
    pub op: OpCode,
    pub rd: Operand,
    pub a: Operand,
    pub b: Operand,
    pub ext: SmallVec<[u32; 4]>,
}

impl Inst {
    /// 基础构造：ext 为空。
    pub fn new(op: OpCode, rd: Operand, a: Operand, b: Operand) -> Self {
        Self {
            op,
            rd,
            a,
            b,
            ext: SmallVec::new(),
        }
    }

    fn with_ext(op: OpCode, rd: Operand, a: Operand, b: Operand, ext: &[u32]) -> Self {
        Self {
            op,
            rd,
            a,
            b,
            ext: SmallVec::from_slice(ext),
        }
    }

    // ── IC 系：ext = [0; IC_EXT_WORDS]（IC_SLOTS 组 shape/slot/proto 占位字，VM 运行时回填）──

    /// 内联缓存读属性：结果写入 `dst`，属性键为 `key`。
    pub fn ic_get(dst: Operand, key: Operand) -> Self {
        Self::with_ext(OpCode::IC_GET_PROP, Operand::None, dst, key, &[0; IC_EXT_WORDS])
    }

    /// 内联缓存写属性：`obj[key] = value`。
    pub fn ic_set(obj: Operand, value: Operand, key: Operand) -> Self {
        Self::with_ext(OpCode::IC_SET_PROP, obj, value, key, &[0; IC_EXT_WORDS])
    }

    /// 成员自增：`obj[key]++`，val 为当前值寄存器。
    pub fn member_inc(obj: Operand, val: Operand, key: Operand) -> Self {
        Self::with_ext(OpCode::MEMBER_INC, obj, val, key, &[0; IC_EXT_WORDS])
    }

    /// 成员自减：`obj[key]--`，val 为当前值寄存器。
    pub fn member_dec(obj: Operand, val: Operand, key: Operand) -> Self {
        Self::with_ext(OpCode::MEMBER_DEC, obj, val, key, &[0; IC_EXT_WORDS])
    }

    // ── Call 系：ext = [nargs | (存活上界 << 8)] ──
    // 低 8 位 nargs；高 8 位由 RegAlloc 后 `encode_call_window` 回填调用点存活
    // 上界（窗口 regs[0..上界]，0 = 全量）。emit 构造时高 8 位恒 0。

    /// 普通函数调用：rd=callee，a=this，b=首参，ext=[nargs|(上界<<8)]。
    /// 参数从 `first_arg` 起连续占 nargs 个寄存器。
    pub fn call(callee: Operand, this: Operand, first_arg: Operand, nargs: u8) -> Self {
        Self::with_ext(OpCode::CALL, callee, this, first_arg, &[nargs as u32])
    }

    /// 原生函数调用（内置），不经 JS 调用协议。
    pub fn call_native(callee: Operand, this: Operand, first_arg: Operand, nargs: u8) -> Self {
        Self::with_ext(OpCode::CALL_NATIVE, callee, this, first_arg, &[nargs as u32])
    }

    /// `new` 表达式：结果写入 `result`，构造函数为 `constructor`。ext 编码同 `call`。
    pub fn new_expression(result: Operand, constructor: Operand, first_arg: Operand, nargs: u8) -> Self {
        Self::with_ext(OpCode::NEW_EXPRESSION, result, constructor, first_arg, &[nargs as u32])
    }

    /// 派生类构造中的 `super(...)`：结果写入 `result`。ext 编码同 `call`。
    pub fn super_call(result: Operand, first_arg: Operand, nargs: u8) -> Self {
        Self::with_ext(OpCode::SUPER_CALL, result, first_arg, Operand::None, &[nargs as u32])
    }

    /// spread 实参调用：rd=callee，a=this，b 槽未用。
    /// ext=[nstatic|(nspread<<8), 有序实参字…]；每个实参字：静态实参为寄存器号，
    /// spread 源为 `0x8000_0000 | 寄存器号`（高位标记），按源码求值序排列。
    pub fn call_spread(callee: Operand, this: Operand, words: &[u32]) -> Self {
        let ext = spread_ext(words);
        Self::with_ext(OpCode::CALL_SPREAD, callee, this, Operand::None, &ext)
    }

    /// spread 实参 `new`：结果写入 `result`，构造函数为 `constructor`。
    pub fn new_expression_spread(result: Operand, constructor: Operand, words: &[u32]) -> Self {
        let ext = spread_ext(words);
        Self::with_ext(OpCode::NEW_EXPRESSION_SPREAD, result, constructor, Operand::None, &ext)
    }

    /// 派生类构造中的 `super(...spread)`：结果写入 `result`。
    pub fn super_call_spread(result: Operand, words: &[u32]) -> Self {
        let ext = spread_ext(words);
        Self::with_ext(OpCode::SUPER_CALL_SPREAD, result, Operand::None, Operand::None, &ext)
    }

    // ── 其他带 ext 字 ──

    /// 私有成员读取：result=结果，obj=接收者，key=私有名 id。
    /// ext = [brand_reg, brand_id]：brand_reg 为当前类 brand 对象寄存器（0 表示跳过
    /// brand 检查，instance 字段路径），brand_id 为实例 brand 槽的私有名 id。
    pub fn get_private(result: Operand, obj: Operand, key: Operand, brand_reg: u32, brand_id: u32) -> Self {
        Self::with_ext(OpCode::GET_PRIVATE, result, obj, key, &[brand_reg, brand_id])
    }

    /// 私有名 `in` 判定：result=结果，obj=接收者，key=私有名 id。
    /// ext = [brand_reg, brand_id]：brand_reg 为当前类 brand 对象寄存器（0 表示跳过
    /// brand 检查），brand_id 为实例 brand 槽的私有名 id。判定 own 私有槽（字段）或
    /// own brand（方法/访问器，槽在 home）——不跨原型链（PrivateFieldIn）。
    pub fn private_brand_in(result: Operand, obj: Operand, key: Operand, brand_reg: u32, brand_id: u32) -> Self {
        Self::with_ext(OpCode::PRIVATE_BRAND_IN, result, obj, key, &[brand_reg, brand_id])
    }

    /// 私有成员写入：obj=接收者，value=新值，key=私有名 id。ext 语义同 `get_private`。
    pub fn set_private(obj: Operand, value: Operand, key: Operand, brand_reg: u32, brand_id: u32) -> Self {
        Self::with_ext(OpCode::SET_PRIVATE, obj, value, key, &[brand_reg, brand_id])
    }

    /// 私有成员初始化：target=接收者，value=初值，key=私有名 id。
    /// ext = [is_method]：1 表示私有方法槽（不可写），0 表示字段/brand 槽。
    pub fn init_private(target: Operand, value: Operand, key: Operand, is_method: bool) -> Self {
        Self::with_ext(OpCode::INIT_PRIVATE, target, value, key, &[is_method as u32])
    }

    /// 定义访问器属性：home 为宿主对象，get/set 为访问器函数寄存器，key_idx 为属性名常量下标。
    pub fn define_accessor(home: Operand, get: Operand, set: Operand, key_idx: u32) -> Self {
        Self::with_ext(OpCode::DEFINE_ACCESSOR, home, get, set, &[key_idx])
    }

    /// 定义访问器属性并指定描述符：ext = [key_idx, attrs]（attrs 位同 DEFINE_PROP_ATTRS）。
    pub fn define_accessor_attrs(home: Operand, get: Operand, set: Operand, key_idx: u32, attrs: u32) -> Self {
        Self::with_ext(OpCode::DEFINE_ACCESSOR_ATTRS, home, get, set, &[key_idx, attrs])
    }

    /// 定义计算键访问器属性并指定描述符：ext = [key 寄存器（高位标记 `0x8000_0000 | key_reg`）,
    /// attrs]（attrs 位同 DEFINE_PROP_ATTRS），键值运行期从寄存器读取。
    pub fn define_accessor_attrs_dynamic(home: Operand, get: Operand, set: Operand, key_reg: u32, attrs: u32) -> Self {
        Self::with_ext(OpCode::DEFINE_ACCESSOR_ATTRS_DYNAMIC, home, get, set, &[0x8000_0000 | key_reg, attrs])
    }
    /// 定义访问器属性（运行时计算键）：home 为宿主对象，get/set 为访问器函数寄存器，
    /// key_reg 为键值寄存器（编码进 ext[0]，高位标记 `0x8000_0000 | key_reg`）。
    pub fn define_accessor_dynamic(home: Operand, get: Operand, set: Operand, key_reg: u32) -> Self {
        Self::with_ext(OpCode::DEFINE_ACCESSOR_DYNAMIC, home, get, set, &[0x8000_0000 | key_reg])
    }

    /// define 数据属性：target 为宿主对象，value/key 为寄存器。
    /// 不触发原型链 setter，与 SET_PROP 语义不同。
    pub fn define_prop(target: Operand, value: Operand, key: Operand) -> Self {
        Self::new(OpCode::DEFINE_PROP, target, value, key)
    }

    /// define 数据属性并指定描述符：ext = [attrs]（bit0=writable, bit1=enumerable, bit2=configurable，
    /// 与 PropAttributes 位一致）；class 方法/constructor/prototype 需要非枚举或不可写描述符。
    pub fn define_prop_attrs(target: Operand, value: Operand, key: Operand, attrs: u32) -> Self {
        Self::with_ext(OpCode::DEFINE_PROP_ATTRS, target, value, key, &[attrs])
    }
    /// 定义全局 var 绑定数据属性：target 为全局对象，value/key 为寄存器。
    /// 属性可写/可枚举/不可配置（脚本顶层 var/function 声明的属性描述符）。
    pub fn define_global_prop(target: Operand, value: Operand, key: Operand) -> Self {
        Self::new(OpCode::DEFINE_GLOBAL_PROP, target, value, key)
    }

    /// 定义隐式全局数据属性：ext = [key_idx]（键常量池下标），value 放 a 槽。
    /// 全局对象由 VM 运行期从 session 解析（不依赖 this 寄存器），属性可写/可枚举/
    /// 可配置（未声明标识符写与 eval 脚本 var/函数声明的属性描述符）。
    pub fn define_global_prop_c(value: Operand, key_idx: u16) -> Self {
        Self::with_ext(OpCode::DEFINE_GLOBAL_PROP_C, Operand::None, value, Operand::None, &[key_idx as u32])
    }

    /// 严格模式全局写：ext = [key_idx]（键常量池下标），value 放 a 槽。运行期先做
    /// HasProperty 检查——属性缺失抛 ReferenceError（严格模式未声明标识符写），
    /// 存在则定义可写/可枚举/可配置数据属性。
    pub fn define_global_prop_c_strict(value: Operand, key_idx: u16) -> Self {
        Self::with_ext(
            OpCode::DEFINE_GLOBAL_PROP_C_STRICT,
            Operand::None,
            value,
            Operand::None,
            &[key_idx as u32],
        )
    }

    /// 顶层 var 声明的全局属性 define-if-absent：target 为全局对象，value/key 为寄存器。
    /// 既有属性零动作；缺失新建可写/可枚举/不可配置（脚本 GDI 序言，CreateGlobalVarBinding
    /// 对既有数据描述符零修改）。
    pub fn define_global_prop_if_absent(target: Operand, value: Operand, key: Operand) -> Self {
        Self::new(OpCode::DEFINE_GLOBAL_PROP_IF_ABSENT, target, value, key)
    }

    /// eval 脚本顶层 var 声明的全局属性 define-if-absent：ext = [key_idx]（键常量池
    /// 下标），value 放 a 槽。既有属性零动作；缺失新建可写/可枚举/可配置。
    pub fn define_global_prop_c_if_absent(value: Operand, key_idx: u16) -> Self {
        Self::with_ext(
            OpCode::DEFINE_GLOBAL_PROP_C_IF_ABSENT,
            Operand::None,
            value,
            Operand::None,
            &[key_idx as u32],
        )
    }

    /// 全局词法环境写：ext = [key_idx]（键常量池下标），value 放 a 槽。镜像对象
    /// 由 VM 运行期从 session 解析（不依赖 this 寄存器）。顶层 let/const 声明与
    /// 赋值双写镜像，使跨脚本读经镜像可见。
    pub fn store_global_lex(value: Operand, key_idx: u16) -> Self {
        Self::with_ext(OpCode::STORE_GLOBAL_LEX, Operand::None, value, Operand::None, &[key_idx as u32])
    }

    /// 顶层词法绑定的预声明占位镜像写：与 [`Inst::store_global_lex`] 同形，ext 字
    /// 第 16 位为未初始化标记。运行期镜像槽收 undefined，名字登记进未初始化集合；
    /// 声明点与赋值的普通镜像写（无标记）移除该名字。严格隐式全局写据此区分
    /// 处于时间死区（TDZ）的绑定并抛 ReferenceError。
    pub fn store_global_lex_uninit(value: Operand, key_idx: u16) -> Self {
        Self::with_ext(
            OpCode::STORE_GLOBAL_LEX,
            Operand::None,
            value,
            Operand::None,
            &[key_idx as u32 | STORE_GLOBAL_LEX_UNINIT_BIT],
        )
    }

    /// const/class 顶层词法绑定的镜像写：与 [`Inst::store_global_lex`] 同形，ext 字
    /// 第 17 位为 const 登记标记。运行期把名字登记进镜像隐藏 const 集，直接 eval
    /// 泄漏名撞顶层 const 的裸写落镜像前查集抛 TypeError。const 声明初始化用此构造。
    pub fn store_global_lex_const(value: Operand, key_idx: u16) -> Self {
        Self::with_ext(
            OpCode::STORE_GLOBAL_LEX,
            Operand::None,
            value,
            Operand::None,
            &[key_idx as u32 | STORE_GLOBAL_LEX_CONST_BIT],
        )
    }

    /// sloppy eval 声明实例化撞词法检查：imm16 = 键常量池下标。运行期查全局词法
    /// 镜像自有属性，命中抛 SyntaxError（var/函数声明名撞全局词法绑定）。键走 imm16
    /// 拆字（与 LOAD_GLOBAL_LEX 同形），无 ext 字、无寄存器操作数。
    pub fn check_var_lex_collision(key_idx: u16) -> Self {
        Self::new(OpCode::CHECK_VAR_LEX_COLLISION, Operand::None, Operand::Const(key_idx), Operand::None)
    }

    /// 带调用方词法环境的直接 eval 撞词法检查：rd = lex 名字集数组寄存器
    /// （meta[1] 词法数组，eval 帧头解包进合成形参槽），imm16 = 键常量池下标。
    /// 运行期读数组线性扫描，命中抛 SyntaxError（eval var/函数声明名撞调用方帧
    /// 词法绑定）。词法名集经 rd 槽携带（0xF7 不写寄存器，rd 槽复用为词法名集
    /// 源），键走 imm16 拆字（与 0xF6 同形）。
    pub fn check_var_lex_collision_env(env_reg: u32, key_idx: u16) -> Self {
        Self::new(
            OpCode::CHECK_VAR_LEX_COLLISION_ENV,
            Operand::Reg(env_reg),
            Operand::Const(key_idx),
            Operand::None,
        )
    }

    /// 全局词法镜像成员探测：rd = 结果寄存器（布尔），imm16 = 键常量池下标。运行期
    /// 查镜像自有属性，命中写 true 未命中写 false（泄漏名撞全局词法的探测，命中时
    /// 泄漏声明写跳过全局属性落点）。键走 imm16 拆字（与 0xF6 同形），rd 槽为输出。
    pub fn check_var_lex_mirror_member(rd: u32, key_idx: u16) -> Self {
        Self::new(
            OpCode::CHECK_VAR_LEX_MIRROR_MEMBER,
            Operand::Reg(rd),
            Operand::Const(key_idx),
            Operand::None,
        )
    }

    /// 调用方词法快照成员探测：rd = 结果寄存器（布尔），a = lex 名字集数组寄存器
    /// （meta[1] 词法数组，eval 帧头解包进合成形参槽），b = 键寄存器。运行期读数组
    /// 线性扫描，命中写 true 未命中写 false（泄漏名撞调用方词法的探测，命中时声明写
    /// 跳过环境同步）。操作数布局与 CHECK_EVAL_NO_DEL 同形。
    pub fn check_var_lex_env_member(rd: u32, env_reg: u32, key_reg: u32) -> Self {
        Self::new(
            OpCode::CHECK_VAR_LEX_ENV_MEMBER,
            Operand::Reg(rd),
            Operand::Reg(env_reg),
            Operand::Reg(key_reg),
        )
    }

    /// 顶层函数声明的全局绑定声明检查（GDI step 9）：target 为全局对象，key 为
    /// 声明名寄存器。运行期按 CanDeclareGlobalFunction 判定——撞既有不可配置
    /// 非可写数据属性（或不可扩展上的缺失名）抛 TypeError。
    pub fn can_declare_global_func(target: Operand, key: Operand) -> Self {
        Self::new(OpCode::CAN_DECLARE_GLOBAL_FUNC, target, Operand::None, key)
    }

    /// 创建全局函数绑定（CreateGlobalFunctionBinding，脚本面 deletable=false）：
    /// target 为全局对象，value/key 为寄存器。缺失或既有可配置属性定义可写/可枚举/
    /// 不可配置数据属性；既有不可配置可写数据属性仅更新值保描述符。
    pub fn define_global_func_bind(target: Operand, value: Operand, key: Operand) -> Self {
        Self::new(OpCode::DEFINE_GLOBAL_FUNC_BIND, target, value, key)
    }

    /// eval 脚本顶层函数声明的全局函数绑定（CreateGlobalFunctionBinding，eval 面
    /// deletable=true）：ext = [key_idx]（键常量池下标），value 放 a 槽；全局对象由
    /// VM 运行期从 session 解析（不依赖 this）。缺失或既有可配置属性定义可写/可枚举/
    /// 可配置数据属性（全重配替换既有描述符）；既有不可配置可写数据属性仅更新值保
    /// 描述符；既有不可配置不可写数据或 accessor 抛 TypeError。
    pub fn define_global_func_bind_c(value: Operand, key_idx: u16) -> Self {
        Self::with_ext(OpCode::DEFINE_GLOBAL_FUNC_BIND_C, Operand::None, value, Operand::None, &[key_idx as u32])
    }

    /// 静态删除属性：obj 同时放 rd/a 槽，const_idx 为属性名常量下标。
    pub fn delete_prop_static(obj: Operand, const_idx: u32) -> Self {
        Self::with_ext(OpCode::DELETE_PROP_STATIC, obj, obj, Operand::None, &[const_idx])
    }

    /// 删除全局内置数据属性（delete 标识符）：ext = [key_idx]（键常量池下标），
    /// `result` 放 rd 槽（布尔删除结果），`slot` 放 a 槽（内置镜像槽寄存器，删除
    /// 成功时写 undefined；无槽传 None）。全局对象由 VM 运行期从 session 解析。
    pub fn delete_global_prop_c(result: Operand, slot: Operand, key_idx: u16) -> Self {
        Self::with_ext(OpCode::DELETE_GLOBAL_PROP_C, result, slot, Operand::None, &[key_idx as u32])
    }

    /// 对象 rest 展开：`{...src, 排除 excluded_idx 常量列出的键}` 存入 `rest`。
    /// `excl_arr` 为可选运行时 excluded 键数组寄存器（computed key 求值结果），
    /// None 时仅用编译期 excluded_idx 常量。
    pub fn rest_object(rest: Operand, src: Operand, excluded_idx: u32, excl_arr: Option<Operand>) -> Self {
        Self::with_ext(OpCode::REST_OBJECT, rest, src, excl_arr.unwrap_or(Operand::None), &[excluded_idx])
    }

    /// 对象字面量 spread 展开：把源 `src` 的可枚举自有属性写入目标对象 `rd`（原地改）。
    /// 语义 = CopyDataProperties 的"非 null/undefined 源"：null/undefined 合法（空展开），
    /// 与 REST_OBJECT（对 null/undefined 抛 TypeError）不同。
    pub fn spread_object(target: Operand, src: Operand) -> Self {
        Self::new(OpCode::SPREAD_OBJECT, target, src, Operand::None)
    }

    /// 对象字面量批量构造：`dst` 为新对象，a 槽编码纯静态数据键前缀的属性数（≤255），
    /// ext 为每键的常量池下标（`Constant::String`）。运行时按键序链式预建 shape，
    /// 后续逐个 `SET_PROP_BATCH` 纯槽写。
    pub fn new_object(dst: Operand, nprops: u32, key_idxs: &[u32]) -> Self {
        Self::with_ext(OpCode::NEW_OBJECT, dst, Operand::Imm(nprops as u16), Operand::None, key_idxs)
    }

    /// 对象字面量批量构造的纯槽写：`target[slot] = value`。slot 对应键序预建 shape 的槽位，
    /// 不做键解析/形状变更。
    pub fn set_prop_batch(target: Operand, value: Operand, slot: u16) -> Self {
        Self::new(OpCode::SET_PROP_BATCH, target, value, Operand::Imm(slot))
    }

    /// 计算键 ToPropertyKey 推导：rd=key、a=key 原地推导。类定义期键数组循环用，
    /// 把原始计算键一次推导成字符串/Symbol；对象键无可用转换方法抛 TypeError。
    pub fn to_prop_key(key: Operand) -> Self {
        Self::new(OpCode::TO_PROP_KEY, key, key, Operand::None)
    }

    /// 类定义期 heritage 连接：`ctor` 与 `proto` 分别连接父构造器和父原型。
    /// `heritage` 为 null 时构造器连 Function.prototype、原型连 null；非 null
    /// 先做 IsConstructor，再读一次 prototype。
    pub fn init_class_heritage(ctor: Operand, proto: Operand, heritage: Operand) -> Self {
        Self::new(OpCode::INIT_CLASS_HERITAGE, ctor, proto, heritage)
    }

    /// 多操作数拼接（连续 `+` 表达式摊平）：rd=结果，首操作数放 a 槽，
    /// ext=[n, op2..opn]（n=操作数总数，ext 字数 = 1+(n-1) = n）。
    /// 操作数按源码求值序排列，emit 层保证 ≥3 个（<3 退化 ADD）；op 字无高位标记。
    pub fn concat_n(dst: Operand, operands: &[u32]) -> Self {
        debug_assert!(operands.len() >= 3, "CONCAT_N 仅用于 ≥3 操作数摊平");
        let mut ext = SmallVec::with_capacity(operands.len());
        ext.push(operands.len() as u32);
        ext.extend_from_slice(&operands[1..]);
        Self {
            op: OpCode::CONCAT_N,
            rd: dst,
            a: Operand::Reg(operands[0]),
            b: Operand::None,
            ext,
        }
    }

    /// TEMPLATE_STR：变长 ext。首字打包 `(segment_count<<16) | total_len_hint`，
    /// 后续每 quasi 一项 `quasi_const_idx & 0x7FFF_FFFF`，其后若跟表达式再一项 `0x8000_0000 | expr_reg`。
    pub fn template_str(dst: Operand, segment_count: u32, total_len_hint: u16, parts: &[u32]) -> Self {
        let mut ext = SmallVec::with_capacity(2 + parts.len());
        ext.push(((segment_count & 0xFFFF) << 16) | (total_len_hint as u32 & 0xFFFF));
        ext.extend_from_slice(parts);
        Self {
            op: OpCode::TEMPLATE_STR,
            rd: dst,
            a: Operand::None,
            b: Operand::None,
            ext,
        }
    }

    /// GET_TEMPLATE_OBJECT：构建/取缓存模板对象（GetTemplateObject 语义）。
    ///
    /// # ext 布局
    /// - `ext[0]`：quasis 段数 n；
    /// - `ext[1..=2n]`：每段交错两个字——cooked 字（`0x8000_0000` 高位标记
    ///   cooked 为 None（非法转义 → 元素为 undefined），低 31 位是常量池下标）
    ///   与 raw 字（常量池下标）；
    /// - `ext[2n+1]`：site 序号（编译树内全局唯一，与模块 flat_id 组成缓存键）。
    pub fn get_template_object(dst: Operand, site_no: u32, cooked_idx: &[u32], raw_idx: &[u16]) -> Self {
        let n = cooked_idx.len();
        let mut ext = SmallVec::with_capacity(2 + 2 * n);
        ext.push(n as u32);
        for i in 0..n {
            ext.push(cooked_idx[i]);
            ext.push(raw_idx[i] as u32);
        }
        ext.push(site_no);
        Self {
            op: OpCode::GET_TEMPLATE_OBJECT,
            rd: dst,
            a: Operand::None,
            b: Operand::None,
            ext,
        }
    }

    // ── RegAlloc 辅助指令 ──

    /// 寄存器复制 rd = a（RegAlloc 区间拆分时搬值）。
    /// 不可用 LOAD_VAR/STORE_VAR 组合模拟——引入变量绑定语义会误触 const guard。
    pub fn inst_mov(dst: Operand, src: Operand) -> Self {
        Self::with_ext(OpCode::MOV, dst, src, Operand::None, &[])
    }

    /// 溢出：regs[rd] → spill_stack[frame_base + slot]，ext=[slot u16]。
    pub fn inst_spill(src: Operand, slot: u16) -> Self {
        Self::with_ext(OpCode::SPILL, src, Operand::None, Operand::None, &[slot as u32])
    }

    /// 恢复：spill_stack[frame_base + slot] → regs[rd]，ext=[slot u16]。
    pub fn inst_unspill(dst: Operand, slot: u16) -> Self {
        Self::with_ext(OpCode::UNSPILL, dst, Operand::None, Operand::None, &[slot as u32])
    }

    // ── 无 ext：立即数/索引指令（拆字是 lowering 职责）──

    /// 加载常量池常量：`dst = constants[idx]`。a 槽 Const 下标由 lowering 拆字。
    pub fn load_const(dst: Operand, idx: u16) -> Self {
        Self::new(OpCode::LOAD_CONST, dst, Operand::Const(idx), Operand::None)
    }

    /// 创建闭包：`dst = nested[sub_idx]` 实例化。a 槽 Imm 子函数下标由 lowering 拆字。
    pub fn create_closure(dst: Operand, sub_idx: u16) -> Self {
        Self::new(OpCode::CREATE_CLOSURE, dst, Operand::Imm(sub_idx), Operand::None)
    }

    /// 创建 arguments 对象：`dst = 当前帧的实参列表`。运行时从当前帧
    /// （CallFrame 或 inline 同步调用）的实参区构建，无寄存器 use。
    pub fn create_arguments(dst: Operand) -> Self {
        Self::new(OpCode::CREATE_ARGUMENTS, dst, Operand::None, Operand::None)
    }

    /// 创建 rest 参数数组：`dst = 当前帧实参区中下标 ≥ fixed_count 的实参组成的数组`。
    /// `fixed_count` 为 rest 之前的固定形参数，编码进 b 槽（Imm 单字节），运行时
    /// 与 CREATE_ARGUMENTS 同源读实参区，无寄存器 use。
    pub fn create_rest_array(dst: Operand, fixed_count: u32) -> Self {
        Self::new(OpCode::CREATE_REST_ARRAY, dst, Operand::None, Operand::Imm(fixed_count as u16))
    }

    /// 生成器让出：`rd` 为被让出的值；恢复时 `next(v)` 的 `v` 经 reg 0 交付
    /// （与 CALL 同协议，emit 用 `LOAD_VAR(None)` 读取）。
    pub fn yield_value(src: Operand) -> Self {
        Self::new(OpCode::YIELD, src, Operand::None, Operand::None)
    }

    /// `yield*` 委托：`rd` 为内层可迭代对象。运行时取迭代器并转发 next/return/throw，
    /// 委托完成值（内层 done 的 value）经 reg 0 交付，与 `yield_value` 同协议。
    pub fn yield_star(src: Operand) -> Self {
        Self::new(OpCode::YIELD_STAR, src, Operand::None, Operand::None)
    }

    /// 生成器 body 起点标记：调用时参数初始化完成后挂起于此，首次 `next()` 继续。
    pub fn suspend_body() -> Self {
        Self::new(OpCode::SUSPEND_BODY, Operand::None, Operand::None, Operand::None)
    }

    /// `await` 让出：`rd` 为被等待的值（运行时 PromiseResolve 包装）；异步帧挂起，
    /// promise settle 后恢复，值经 reg 0 交付（与 YIELD 同协议）。
    pub fn await_expr(src: Operand) -> Self {
        Self::new(OpCode::AWAIT, src, Operand::None, Operand::None)
    }

    // ── 跳转族：label 放 b 槽，offset 计算是 lowering 职责 ──

    /// 无条件跳转。label 放 b 槽，offset 由 lowering 回填。
    pub fn jmp(label: LabelId) -> Self {
        Self::new(OpCode::JMP, Operand::None, Operand::None, Operand::Label(label))
    }

    /// break 完成：label 指向循环/switch 出口，`crossed` 为逃出的 finally 域数
    /// （emit 词法计算，运行时据此逐个穿越 finally；0 表示未逃出，不产生完成语义）。
    /// `for_of_count`/`for_in_count` 为逃出的迭代器层数，`dispose_count` 为逃出的
    /// 资源条数，编码进 ext 字——BREAK/CONTINUE 的 a/b 槽被跳转 offset 占用，无空闲位。
    /// 编码：rd 槽放 crossed（≤255），label 放 b 槽，ext[0] 打包两个迭代器计数，
    /// ext[1] 放 dispose_count。
    pub fn brk(label: LabelId, crossed: u16, for_of_count: usize, for_in_count: usize, dispose_count: usize) -> Self {
        Self::with_ext(
            OpCode::BREAK,
            Operand::Imm(crossed),
            Operand::None,
            Operand::Label(label),
            &[pack_escape_counts(for_of_count, for_in_count), dispose_count as u32],
        )
    }

    /// continue 完成：同 break，label 指向循环继续目标。
    pub fn cont(label: LabelId, crossed: u16, for_of_count: usize, for_in_count: usize, dispose_count: usize) -> Self {
        Self::with_ext(
            OpCode::CONTINUE,
            Operand::Imm(crossed),
            Operand::None,
            Operand::Label(label),
            &[pack_escape_counts(for_of_count, for_in_count), dispose_count as u32],
        )
    }

    /// return 完成：`src` 为返回值寄存器（None = 隐式 undefined，reg 0）。
    /// `for_of_count`/`for_in_count` 为逃出的迭代器层数，`dispose_count` 为逃出的
    /// 资源条数，编码进 ext 字。
    pub fn ret(src: Operand, for_of_count: usize, for_in_count: usize, dispose_count: usize) -> Self {
        Self::with_ext(
            OpCode::RETURN,
            src,
            Operand::None,
            Operand::None,
            &[pack_escape_counts(for_of_count, for_in_count), dispose_count as u32],
        )
    }

    /// 条件寄存器为 false 时跳转。
    pub fn jmp_if_false(cond_reg: u32, label: LabelId) -> Self {
        Self::new(OpCode::JMP_IF_FALSE, Operand::Reg(cond_reg), Operand::None, Operand::Label(label))
    }

    /// 条件寄存器为 true 时跳转。
    pub fn jmp_if_true(cond_reg: u32, label: LabelId) -> Self {
        Self::new(OpCode::JMP_IF_TRUE, Operand::Reg(cond_reg), Operand::None, Operand::Label(label))
    }

    /// 条件寄存器为 null/undefined 时跳转（`??` / 可选链短路）。
    pub fn jmp_if_nullish(cond_reg: u32, label: LabelId) -> Self {
        Self::new(OpCode::JMP_IF_NULLISH, Operand::Reg(cond_reg), Operand::None, Operand::Label(label))
    }

    /// try 块起始，label 指向对应的 catch/finally 处理入口。
    pub fn try_begin(label: LabelId) -> Self {
        Self::new(OpCode::TRY_BEGIN, Operand::None, Operand::None, Operand::Label(label))
    }

    /// try-finally 块起始，label 指向 finally 入口。
    pub fn try_finally_begin(label: LabelId) -> Self {
        Self::new(OpCode::TRY_FINALLY_BEGIN, Operand::None, Operand::None, Operand::Label(label))
    }

    /// finally 体入口标记：运行时置位对应 try handler 的 `finally_active`。
    pub fn try_finally_enter() -> Self {
        Self::new(OpCode::TRY_FINALLY_ENTER, Operand::None, Operand::None, Operand::None)
    }
}

/// 把逃出的 for-of / for-in 层数打包进一个 ext 字：低 16 位 for-of，高 16 位 for-in。
/// 层数受寄存器上限约束（每层循环消耗若干 vreg），16 位覆盖远超实际可能。
fn pack_escape_counts(for_of_count: usize, for_in_count: usize) -> u32 {
    ((for_in_count.min(0xFFFF) as u32) << 16) | (for_of_count.min(0xFFFF) as u32)
}

/// spread 调用系 ext 构造：首字打包 `nstatic | (nspread << 8)`，后续按源码求值序排列
/// 每个实参字（静态实参 = 寄存器号，spread 源 = `0x8000_0000 | 寄存器号`）。
fn spread_ext(words: &[u32]) -> SmallVec<[u32; 4]> {
    let nspread = words.iter().filter(|w| *w >> 31 == 1).count() as u32;
    let nstatic = (words.len() as u32) - nspread;
    let mut ext = SmallVec::with_capacity(1 + words.len());
    ext.push(nstatic | (nspread << 8));
    ext.extend_from_slice(words);
    ext
}
