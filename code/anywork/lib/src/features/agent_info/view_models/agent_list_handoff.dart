import 'package:flutter_riverpod/flutter_riverpod.dart';

/// 成员行成功进入会话后待承接的右栏意图：目标线程 id。
///
/// 承载它的 owner 在工作区重建、Native↔ACP 切换与加载过渡期间保持稳定：
/// 发起切换的列表连接器只写入一次（命令返回时它可能已随旧线程卸载），
/// 目标线程的工作区在首次构建时按实际布局消费并清除。
final agentListHandoffProvider =
    NotifierProvider<AgentListHandoffNotifier, String?>(
      AgentListHandoffNotifier.new,
      name: 'agentListHandoffProvider',
    );

class AgentListHandoffNotifier extends Notifier<String?> {
  @override
  String? build() => null;

  /// 选中事实已变为 [threadId]：该线程的工作区据此承接右栏。
  void record(String threadId) => state = threadId;

  /// 只清除仍指向 [threadId] 的意图。
  ///
  /// 帧后回调可能晚于更新的记录：只清自己消费或放弃的那一个，
  /// 不抹掉期间新写入的意图。
  void clearIfMatches(String threadId) {
    if (state == threadId) state = null;
  }
}
