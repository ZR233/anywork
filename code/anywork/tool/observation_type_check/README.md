# 生成期观测类型校验（Issue #802）

在**一个 generation pass** 内验证生成器要暴露给 Dart 的观测类型：每个绑定在自己的 wrapper library
里保留原始 imports，统一聚合单元用唯一 prefix 引用各 wrapper 的公共 typedef，再从公开 AST 的
`returnType.type` 取 resolved `DartType`，在同一 `AnalysisContextCollection` / `AnalysisSession`
内用 `==` 两两判等。唯一性只由 `DartType.operator==` 决定，不用 display string、`toString`、
`isSubtypeOf` 或自建类型 canonicalizer。

## 运行位置与包上下文

- 工具在 `code/anywork/tool/`，所以用 `code/anywork` 的 dev dependency `analyzer 14.7.0` 运行。
- `AnalysisContextCollection` 的分析根是 **`code/anywork_client`**（真实 DTO 所在包），不是 app 包。
- 临时 wrapper/聚合单元必须落在该包内未被排除的路径（默认 `code/anywork_client/build/observation_type_check/`）：
  `.dart_tool` 被 analyzer 自身排除，隐藏目录与 app 的 `build/**` 也不在分析上下文内。
- 该包需要已有 `.dart_tool/package_config.json`（`dart pub get --offline --enforce-lockfile`），
  本工具不安装依赖、不改锁文件。

## 清单契约（`version: 1`）

```json
{
  "version": 1,
  "entries": [
    {
      "exportId": "thread.message.count",
      "owner": {"file": "src/observe/message.rs", "line": 41, "column": 9},
      "dart": {
        "typeExpression": "acp.CanonicalValue<int>",
        "imports": [{"uri": "package:anywork_client/anywork_client.dart", "prefix": "acp"}]
      }
    }
  ]
}
```

- `entries` 是有序数组，顺序决定冲突报告与 `checkN` 编号。
- `exportId` 必须非空且唯一；`owner` 三个字段都必填（1 基）。
- `dart.typeExpression` 原样写入 wrapper 的 `typedef ObservedType<i> = <表达式>;`。
  生产发布入口先用官方 analyzer 语法 API 检查完整候选，允许闭合名义类型的多行泛型写法；
  不以字符或括号计数替代 Dart 语法解析。
- `dart.imports[].uri` 必须是**可解析的规范 `package:` 或 `dart:` URI**，原样写入 wrapper。
  面向待生成 binding 的库不能用相对路径或 `file:`：
  - `externalImportRelative`：相对路径（含 `../`、绝对文件路径）。
  - `externalImportScheme`：`file:`、`http:` 等非 `package`/`dart` scheme。
  - `externalImportMalformed`：`package:`/`dart:` 形态不合法（空路径、空段、`.`/`..`）。
  诊断会带上该 entry 的 `exportId` 与 `owner`（file:line:column）。

  原因已实测：wrapper 位于 `lib/` 之外时，用相对路径进入另一个库根会让同一个类在运行时被加载两次
  （analyzer 静态 `==` 仍为真，运行时 `identical`/`==` 为假）。自测里的
  `runtime_split_witness_shows_duplicate_class` 就是这个风险的回归；规范 URI 由 Rust IR/生成器提供，
  不能从类型名反推。
- 未知键、非 1 版本、缺失字段都会被拒绝（`invalidManifest`），避免 IR 漂移被静默接受。

## 接受与拒绝

接受：非空、非 nullable 的**名义 class / enum**（含 `sealed`，注意 sealed 隐式 abstract，所以
"具体"不能理解为非 abstract），类型实参递归闭合。

拒绝（值就是报告里的 `reason`）：`dynamicType`、`objectType`、`neverType`、`voidType`、
`nullableType`、`openTypeParameter`、`functionType`、`recordType`、`extensionTypeErasure`
（extension type 运行时擦除，`Type` 无法区分）、`invalidType`、`nullType`、
`unsupportedElementKind`、`unionType`。

`unionType`：`dart:async FutureOr<S>` 是特殊联合类型，不是名义 class/enum。analyzer 内部用私有的
`FutureOrTypeImpl` 表示，公开层面表现为 `InterfaceType` 且 `DartType.isDartAsyncFutureOr == true`
（`element.kind == CLASS`、`libraryUri == dart:async`），所以判定用这个官方标志，不按类型名字符串。

边界：该拒绝只作用于**外层公开 T**。作为类型实参时 `FutureOr` 仍被接受，因为 VM 会如实具体化
（实测 `List<FutureOr<int>>` 与 `List<int>` 的运行时 `Type` 不同），拒绝它没有运行时依据。
`dart:async` 的正例应使用名义类，例如 `Completer<int>`。

## 失败闭合

以下情况整趟 pass 失败（`analysisFailed`），不给出任何 per-entry 结论：聚合单元或任一 wrapper
出现 error 诊断（缺 import、未定义类型、歧义导入等）、聚合库解析失败、`checkN` 缺失 resolved
return type、出现 `InvalidType`。

## 报告与退出码

`ValidationReport.toJson()`：`status`、`entries[]`（`accepted`/`reason`/`detail`/`displayString`）、
`conflicts[]`（两个 `exportId` + 两个 `owner`）、`diagnostics[]`、`problems[]`、`summary`。

`cli.dart` 退出码：`0` ok；`1` rejected 或 conflicts；`2` invalidManifest；`3` analysisFailed。

```sh
cd code/anywork
dart run tool/observation_type_check/cli.dart --manifest=<file.json> --out=report.json
dart run tool/observation_type_check/self_test.dart
```

## 复用 API

```dart
final report = await validateObservationTypesJson(
  manifestJson: manifestText,
  clientRoot: defaultClientRoot(),
  workspaceDir: defaultWorkspace(defaultClientRoot()),
);
if (!report.isOk) { /* 按 status 处理，冲突里带双方 exportId 与 Owner */ }
```

## 运行时 glue：先列表、后 Map

`observation_binding_registry.dart` 不依赖 analyzer，供生成 glue 复用/内联：

```dart
const bindings = <ObservationBinding<String>>[
  ObservationBinding(exportId: 'a', type: Foo, value: ...),
  ObservationBinding(exportId: 'b', type: Bar, value: ...),
];
final map = buildObservationBindingMap(bindings); // 重复 Type 抛 DuplicateObservationBindingType
```

先比较真实 `Type` 再建 Map，后项不会覆盖前项。extension type 与表示类型在运行时同 `Type`，
即使生成期规则漏放，这里也会失败。

## 已有生成文件的所有权

Rust `observation_bindings` 的生成与检查共用旧文件认领边界，且 GUI 共享生成步骤之前先做只读预检。
`cli.dart --ownership` 从 stdin 接收旧文件原文及 Rust emitter 的受控静态模板，只做语法和完整结构验证，
不加载 SDK 语义上下文。旧类型或 import 即使已经删除，也不影响认领；旧文件不必与当前 manifest 一致。

认领要求：普通文件而非符号链接、精确 provenance、完整 `CompilationUnit` 无语法错误、
仅有生成的 class/const table/function 与白名单 import/row、动态类型切片经官方类型语法解析、
静态模板重建后的整份字节完全相等。额外 directive、声明、注释、同一 import 行的手写代码、
未消费 token 或任何未知/损坏内容都拒绝，拒绝不改写文件。AST 原文取 `offset/end` 切片，不用 `toSource()`。

URI 和 prefix 的语法规则由 `manifest.dart` 统一维护，生产候选和旧文件认领共用。
URI 通过标准 `Uri` 解析，同时要求原始拼写等于规范结果；空 path、空段、`.`/`..`、
编码字符（包括编码 dot/slash/backslash 及二重编码）、authority/query/fragment 均拒绝。
生产文件只接受 `dart:` 库名与 `package:anywork_client/` 路径；不检查旧库是否仍存在。
保留 prefix 直接使用 Rust emitter 传入的 `RESERVED_GENERATED_NAMES`，不在 Dart 另设同名清单；
重复 prefix、Dart 非法标识符与关键字也拒绝。

新候选另在真实 Client package 的同一 `AnalysisSession` 内做 `DartType ==` 判等，
并在真实输出 URI 上通过只读 overlay 检查完整候选的所有 analyzer 诊断。语法认领不替代这个语义门禁。
Rust 不隐式运行 Pub；缺 package 配置直接报错。advisory lock 仅协调项目发布者，不排斥编辑器，
也不作为覆盖并发修改的授权。

### 发布与并发内容保留

完成所有权及候选完整校验后，发布器先尝试只读无变化判断：已校验旧快照必须等于候选，
且发布时实际可读的普通目标字节也完全相等，读取前后未观察到 metadata 漂移。
此时返回并报告 `Unchanged`，不创建保留区、不移动文件、不 hard-link，也不替换原 inode。
缺失、symlink/目录或读取错误不算无变化；字节不同或观察到漂移不走这个分支。
这只说明最后读到的内容相同且本工具没有写入，不是 CAS；编辑器之后的修改原样保留，不自行还原。

初次生成或真实变化时，发布器在输出文件同目录独占创建 `.文件名.publish-随机值/` 保留区，写入并 flush `candidate`，
然后把**提交边界上实际存在的旧目录项**移动到保留区的 `previous`，在移入后核验旧指纹，
最后使用 `hard_link(candidate, 输出路径)` no-clobber 安装；从不把候选 rename 到 live 路径。
目标原本缺失时只做 no-clobber 安装。

- 移动前发生的原子保存：实际保存的内容被移动并保留；不符原指纹则报错，不安装候选。
- 移动后重建输出路径：安装失败，新目录项不被覆盖，旧项仍在 `previous`。
- 编辑器持续持有旧文件并原地写入：写入继续落在 `previous` 的原 inode 上，因此成功后也不得清理它。
- 被换成 symlink/目录等非普通项：不跟随它；若已被移动，完整保留该项并报错。
- 目标消失、跨文件系统、hard-link 不支持、Windows sharing/permission 等错误：原错误向上传递，
  不做 copy/delete fallback，也不做可能覆盖新文件的自动回滚。

**进入保留发布流程后，成功和失败均报告保留区、`previous` 和 `candidate` 的真实路径。保留区关闭所有 Drop/自动删除，
发布器从不 unlink 其中内容。** 移动失败时旧项仍在原处；移动成功而后续失败时，输出路径可能缺失，
也可能已有编辑器创建的新项。请按报告位置人工核对和恢复，不盲目 rename 覆盖 live 路径。
没有“写者已关闭旧句柄”的证据前不得删除 `previous`；本实现不提供自动清理入口。
真实更新仍会永久增加一个保留目录及候选 inode；重复无变化不再增加。
已有保留区不因这项优化被删除、移动或自动归档，人工恢复与清理边界不变。

这是“保留并发内容”的发布，不是原子替换/CAS：目标路径在两步间可能短暂缺失；
不声称断电耐久性，也不防御有同等权限者恶意改写父目录或私有保留区。
实现复用现有 `tempfile` 的独占目录和 `keep` 生命周期、Rust 标准 `rename`/`hard_link`，
没有新增依赖或另一套平台文件发布运行时。

## 语义检查的已知限制

- wrapper 的 typedef 占用了 `DartType.alias` 槽位，源别名（如 `DupAliasChain`）在报告里不可见；
  判等不依赖别名，`DupAliasChain == Dup` 已由自测覆盖。
- 不支持 `part`/条件导入/`export show-hide` 的专门验证（未测）。
- 工具内部的 wrapper→aggregate 引用仍是相对路径，它是工具生成的临时单元，不在清单策略范围内。
- 只覆盖 `class`/`enum` 名义类型；`mixin` 被拒绝。
- 每次 pass 都重建 `build/observation_type_check/pass/`，成功或失败都会清理。
