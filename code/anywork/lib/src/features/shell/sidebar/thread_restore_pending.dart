import 'package:flutter_riverpod/flutter_riverpod.dart';

/// 归档列表中正在恢复的会话。
///
/// 恢复是一次目录命令，没有可观察的 pending 集合；界面在这里记录在途身份，只用于
/// 禁用重复点击与显示进行中状态，不替代命令本身的成功/失败事实。
final threadRestorePendingProvider =
    NotifierProvider<ThreadRestorePendingNotifier, Set<String>>(
      ThreadRestorePendingNotifier.new,
      name: 'threadRestorePendingProvider',
    );

class ThreadRestorePendingNotifier extends Notifier<Set<String>> {
  @override
  Set<String> build() => const <String>{};

  void mark(String threadId) {
    if (state.contains(threadId)) return;
    state = {...state, threadId};
  }

  void clear(String threadId) {
    if (!state.contains(threadId)) return;
    state = {...state}..remove(threadId);
  }
}
