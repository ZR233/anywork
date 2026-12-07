/// The bounded reconnect policy of an observed source.
///
/// This is the pure policy extracted from the existing product topic
/// transport: a doubling delay, an attempt ceiling and a stability window that
/// resets the ceiling. Timers and attempt counters stay with the owning
/// registry, so the policy itself owns no state and no resource.
final class ReconnectBackoff {
  const ReconnectBackoff({
    this.baseDelay = const Duration(milliseconds: 250),
    this.maxDelay = const Duration(seconds: 5),
    this.maxAttempts = 5,
    this.stableWindow = const Duration(seconds: 10),
  }) : assert(maxAttempts >= 0);

  /// The delay of the first reconnect attempt.
  final Duration baseDelay;

  /// The ceiling of the doubling delay.
  final Duration maxDelay;

  /// How many consecutive attempts are made before the source is left failed.
  final int maxAttempts;

  /// How long a source must stay open before its attempt counter resets.
  final Duration stableWindow;

  /// The delay before attempt [attempt], counted from zero.
  Duration delayFor(int attempt) {
    final shift = attempt < 0 ? 0 : (attempt > 6 ? 6 : attempt);
    final doubled = baseDelay.inMilliseconds * (1 << shift);
    final capped = doubled > maxDelay.inMilliseconds
        ? maxDelay.inMilliseconds
        : doubled;
    return Duration(milliseconds: capped);
  }
}
