/// 界面展示用的 7 位短提交号。
///
/// `null` 与空串代表「没有可展示的提交」，原样返回，由调用方决定回退文案；
/// 展示层不推断提交是否存在。
String? shortCommitId(String? commit) {
  final value = commit?.trim();
  if (value == null || value.isEmpty) return null;
  return value.length <= 7 ? value : value.substring(0, 7);
}
