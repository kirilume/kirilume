# TJS2 脚本引擎

`crates/tjs2` 是零外部依赖的 TJS2 运行时：词法/语法/编译器产出栈式字节码，由字节码 VM 执行；
同时内置原版寄存器字节码的解释器（`legacy.rs`），可直接执行游戏内已编译的 `.tjs`（TJS2100 字节码）。

## 设计映射（对照原 C++ `engine/krkr/src/tjs2`）

| C++ 原实现 | Rust 设计 |
|---|---|
| `tTJSVariant` union + `vt` 判别 | `enum Value`（`value.rs`：Void / Null / Integer / Real / String / Octet / Object） |
| `iTJSDispatch2*` 裸指针 + `AddRef/Release` | `ObjId(index, generation)` 代际句柄 + `Arena<ScriptObject>`（`arena.rs`） |
| `iTJSDispatch2` 虚表分发 + 类继承委托 | `ScriptObject { meta, props, data }`（`object.rs`）：成员解析统一走 VM 的 `resolve_member`（own props → meta 类对象 → 多基类 `bases` 链；后写基类优先、`super` 指向第一个基类）；类构造器同时作为以类名命名的普通方法暴露（`super.Base(...)` / `Base()` this-proxy 调用）；`ObjectData` 只描述内部槽（Array/Closure/Class/Native/NativeFunction） |
| `tTJSNativeClass` / `TJS_BEGIN_NATIVE_*` 宏 | `NativeClassDef` 静态表 + `native_class!` 宏 + `NativeStore`（`Box<dyn Any>` 类型化状态）；`vm.register_native_class(&CLASS)` 纯 Rust 注册；`ClassOps` 提供 get_member / get_index / set_index / call 钩子 |
| `tTJSDispatch` 引用计数对象 | arena 槽位持有；代际校验杜绝悬垂/AABA；不可达对象由 mark-and-sweep GC 回收（`Vm::collect_garbage`） |
| C++ `throw/catch`（`eTJSScriptException`） | `Result<_, TjsThrow>` + VM 自维护 try handler 栈（`error.rs` / `bytecode.rs` 的 `TryHandler` 区间 / `vm.rs`） |
| 闭包 `tTJSVariantClosure { Object, ObjThis }` | `FunctionObject { proto, this_obj }`：函数值只绑定 `this`，不捕获外层局部变量；调用时调用点 receiver 优先，否则用绑定的 `this` |
| 局部变量（VM 负寄存器槽） | 编译期把参数与 `var` / 函数 / 类 / catch 绑定分配到 `Frame.locals` 静态槽位；未声明标识符按 TJS2 规则编译为 `this.<name>`（顶层 `this` 为 global） |
| 寄存器字节码（`tjsInterCodeExec`） | 两套并存：新编译代码走栈式字节码（`bytecode.rs` / `compiler.rs` / `vm.rs`）；游戏自带的 TJS2100 字节码由 `legacy.rs` 的寄存器 VM 解释，共享同一 arena、原生类与属性分发 |

## 模块

| 文件 | 职责 |
|---|---|
| `value.rs` / `ops.rs` | 值类型；类型转换、运算符、比较（bool 是整数、`/` 实数除法、`\` 整除、`+` 字符串拼接） |
| `arena.rs` / `object.rs` / `native.rs` / `error.rs` | 代际 arena；对象与类描述符；原生类描述符、宏与实例状态；编译/运行时错误与异常 |
| `lexer.rs` | 词法（Unicode 标识符、BOM、多行字符串、`//` `/* */`、`#expr`/`$expr` 字符码） |
| `preprocess.rs` | 条件编译 `@if(expr)` / `@set(expr)` / `@endif`（32 位整数表达式 + PP 变量表，保留行号） |
| `ast.rs` / `parser.rs` | 递归下降 + 优先级爬升 |
| `compiler.rs` / `bytecode.rs` | 单遍栈式字节码生成（函数提升、类模板与构造器合成、try/catch 区间）；指令与 `FunctionProto` |
| `vm.rs` | 帧/栈/闭包/调用/类实例/数组与字符串方法/统一成员解析/全部指令执行 |
| `builtins.rs` | 内建全局与核心原生类安装 |
| `array.rs` / `dictionary.rs` / `date.rs` / `math.rs` / `exception.rs` / `regexp.rs` / `regex.rs` | 内建类与正则实现 |
| `format.rs` / `octpack.rs` / `binserde.rs` | `format` 格式化；`Array.pack` / `octet.unpack`；二进制结构化存储（`KBAD100` 头） |
| `legacy.rs` | 原版 TJS2100 寄存器字节码加载与执行（`tjsByteCodeLoader` / `tjsInterCodeExec`） |
| `fxhash.rs` | 内部快速哈希 |

## 语言特性

`crates/tjs2/tests/scripts.rs` 以真实脚本覆盖：

- **声明与函数**：`var`、`const`、`function` 声明/表达式、默认参数、剩余参数、`...` 参数展开（调用 / `new` / `super` / 转发调用者参数）、相邻字符串字面量拼接；
- **闭包**：只绑定 `this`、`incontextof`（含类属性上下文）；
- **类**：字段（含初始化顺序、派生覆盖基类字段）、构造器、方法、`extends` 多基类、`super.method` / `super.field` / `super[dynamic]` / `super.Base(...)`、类体语句与计算键、`property ... getter/setter`；
- **控制流**：`if/else`、`while`、`do-while`、`for`、`switch`（fallthrough/default）、`break/continue`、`return`、`with`、`try/catch/finally`、`throw`、`debugger`；
- **运算符**：全套算术/位运算/比较/严格相等、逗号运算符、三元、`&& ||` 短路、复合赋值、`++/--`、`typeof`、`instanceof`、`invalidate`/`isvalid`/`delete`、字符码 `#expr` / `$expr`、`int` / `real` 转换；
- **字面量**：数组、`%[...]` 对象/字典、正则 `/.../flags`；`null` 与 `void` 区分；
- **条件编译**：`@if` / `@set` / `@endif`（嵌套跳过、PP 变量）。

## 内建类与全局

- 全局：`print`、`String`、`NaN`、`Infinity`、`console`（`log/warn/error`）。
- 核心原生类（与 TJS2 一致注册为原生类，实例 `instanceof` 成立）：`Array`、`Dictionary`、`Date`、`Math`（含 `Math.RandomGenerator`）、`Exception`、`RegExp`。
- 字符串/数字方法（`length`、`indexOf`、`substring`、`substr`、`toUpperCase`…）在 `vm.rs` 按 TJS 方法表分发；`Array` 支持负下标（对齐原版语义）与 `pack`；`Octet` 值支持 `unpack` 与下标读取。
- 结构化存储：`Dictionary.saveStruct/loadStruct/toStructString` 等通过宿主 `VmIo` 读写（文本格式与 `KBAD100` 二进制格式）。

## 原生类注册

引擎侧全部原生类（`krkr-core/src/classes/*`、`krkr-plugin/src/*`）都走同一套机制：

```rust
use tjs2::{native_class, MemberFlags, ObjId, TjsThrow, Value, Vm};

fn add(_vm: &mut Vm, _this: ObjId, args: &[Value]) -> Result<Value, TjsThrow> {
    let a = match args.first() {
        Some(Value::Integer(i)) => *i,
        _ => 0,
    };
    Ok(Value::Integer(a + 1))
}

native_class! {
    class CounterImpl: COUNTER_CLASS {
        name: "Counter";
        state: CounterState;              // 每实例状态（需 Default），存入 NativeStore
        construct: ctor;                  // 可选构造器
        ops: &OPS;                        // 可选 ClassOps：索引/调用/成员钩子
        members: {
            (method "finalize" => tjs2::native::empty_finalize),  // 必须显式注册
            (method "add" => add),
            (getter "value" => get_value),
            (setter "value" => set_value),
            (static method "create" => create),
        }
    }
}

// vm.register_native_class(&COUNTER_CLASS)?;
```

要点：

- 成员是普通 Rust `fn` 指针（`fn(&mut Vm, ObjId, &[Value]) -> Result<Value, TjsThrow>`），无虚表、无 FFI；
- 静态成员（`MemberFlags::STATIC`）在实例上不可见；
- 实例状态用 `NativeState` trait 对象存在对象内部槽；GC 沿 trait 的 `gc_children` 找到引用；
- `finalize` 不做统一默认注入，需要类自己声明（对齐 ncbind 行为）；
- 引擎全局状态通过 `HostHandle`（`vm.host`）共享，而不是每个实例一份。

## 宿主集成 API

- `tjs2::compile(src)` / `compile_expression(src, result_needed)`；`Vm::new(program)`、`run()`；
- 求值：`eval_source`、`eval_source_with_this`、`eval_expression_with_this`、`call_value`、`call_method`、`get_prop_value`；
- 全局访问：`get_global` / `put_global`；原生函数：`make_native_fn`；原生实例：`new_native_instance`；
- `Vm::set_io(VmIo)`：结构化存储/文件的读写回调（`read/write/read_text/write_text/read_bin/write_bin`），不把文件系统拉进 `tjs2`；
- `Vm::set_storage_hooks(StorageHooks)`：带 VM 的 storage 钩子，`var://`、`lzfs://` 等虚拟介质优先于 `VmIo`；
- `vm.host: Option<Box<dyn NativeState>>`：宿主不透明状态（`krkr-core` 存 `HostHandle`）；`vm.ext`：插件/模块私有状态；
- `VmIo` 由 `krkr-core/src/main/app.rs` 接到 `StorageManager`，文本编码规则与引擎存储一致；
- 异常调用栈：`TraceFrame`（新栈帧 / legacy 栈帧 / 命名帧）配合 `TjsThrow` 生成 `Scripts.getTraceString`。

## GC

`Vm::collect_garbage` 是 mark-and-sweep：根集合为全局对象、native class 表、宿主状态、当前调用栈与 `extra_roots`；
遍历对象属性、`ObjectData` 内部槽（闭包 `this_obj`、类父链、原生实例的 `gc_children`）与 `NativeStore`。
新对象分配触达阈值时由引擎主循环择机触发（`can_collect_gc` 防止在脚本执行中途回收）。

## 测试与调试

- `crates/tjs2/tests/scripts.rs`（50+ 端到端脚本）、`native_class.rs`、`gc.rs`；`preprocess.rs` / `ops.rs` / `legacy.rs` / `compiler.rs` / `arena.rs` 内有单测。
- `KRKR_RS_TRACE_TJSFUNC=foo,bar`：打印指定脚本函数的进入/退出与结果；
- `KRKR_RS_TRACE_METHODS=name1,name2`：打印指定成员方法调用（`legacy.rs` 侧）。
