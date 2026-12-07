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
  不接受换行与 `;`（防止写出语句），其余语法交给 Dart 解析器。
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

## 已知限制

- wrapper 的 typedef 占用了 `DartType.alias` 槽位，源别名（如 `DupAliasChain`）在报告里不可见；
  判等不依赖别名，`DupAliasChain == Dup` 已由自测覆盖。
- 不支持 `part`/条件导入/`export show-hide` 的专门验证（未测）。
- 工具内部的 wrapper→aggregate 引用仍是相对路径，它是工具生成的临时单元，不在清单策略范围内。
- 只覆盖 `class`/`enum` 名义类型；`mixin` 被拒绝。
- 每次 pass 都重建 `build/observation_type_check/pass/`，成功或失败都会清理。
