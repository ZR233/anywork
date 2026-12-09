import 'package:anywork_client/models.dart';

/// Wall-clock interval owned by the producer, in Unix milliseconds.
final class WorkTiming {
  const WorkTiming({required this.startedAtMillis, this.finishedAtMillis});
  final int? startedAtMillis;
  final int? finishedAtMillis;

  @override
  bool operator ==(Object other) =>
      other is WorkTiming &&
      startedAtMillis == other.startedAtMillis &&
      finishedAtMillis == other.finishedAtMillis;
  @override
  int get hashCode => Object.hash(startedAtMillis, finishedAtMillis);
}

enum DisplayBlockState { open, sealed }

final class WorkDisplayBlock {
  const WorkDisplayBlock({required this.timing, this.feedGroup});

  final WorkTiming timing;
  final TimelineWorkGroup? feedGroup;
}

final class DisplayBlock {
  const DisplayBlock({
    required this.id,
    required this.blockOrder,
    required this.body,
  });
  final String id;
  final int blockOrder;
  final WorkDisplayBlock body;
}

bool sameDisplayBlock(DisplayBlock first, DisplayBlock second) =>
    first.id == second.id &&
    first.blockOrder == second.blockOrder &&
    first.body.timing == second.body.timing &&
    first.body.feedGroup == second.body.feedGroup;
