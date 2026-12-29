# 排列示例

## Rust 共享函数

原顺序为 `normalize → render → save → export`。入口依次调用保存和展示，两者都依赖规范化。把共享实现移到最后，避免第二个调用者回头找它。

```rust
fn export(raw: &str, saved: &mut Vec<String>) -> String {
    save(raw, saved);
    render(raw)
}

fn save(raw: &str, saved: &mut Vec<String>) {
    saved.push(normalize(raw));
}

fn render(raw: &str) -> String {
    format!("[{}]", normalize(raw))
}

fn normalize(raw: &str) -> String {
    raw.trim().to_lowercase()
}
```

## Dart 异步流程

原顺序为 `_format → _load → report`。移动定义即可，保留 await、错误传播和调用次数。

```dart
Future<String> report(Stream<int> source) async {
  final value = await _load(source);
  return _format(value);
}

Future<int> _load(Stream<int> source) => source.first;

String _format(int value) => 'count=$value';
```

如果加载逻辑已经属于另一个模块，保留原有调用和模块位置。若语言要求先声明后使用，可先给出函数原型，再按调用顺序写定义。
