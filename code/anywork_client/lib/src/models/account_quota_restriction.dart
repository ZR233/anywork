enum AccountQuotaRestrictionReason { exhausted, expired, insufficientBalance }

final class AccountQuotaRestriction {
  const AccountQuotaRestriction({
    required this.reason,
    this.modelId,
    this.nextCheckAt,
    required this.pendingVerification,
  });

  final AccountQuotaRestrictionReason reason;
  final String? modelId;
  final int? nextCheckAt;
  final bool pendingVerification;

  @override
  bool operator ==(Object other) =>
      identical(this, other) ||
      other is AccountQuotaRestriction &&
          reason == other.reason &&
          modelId == other.modelId &&
          nextCheckAt == other.nextCheckAt &&
          pendingVerification == other.pendingVerification;

  @override
  int get hashCode =>
      Object.hash(reason, modelId, nextCheckAt, pendingVerification);

  @override
  String toString() =>
      'AccountQuotaRestriction('
      'reason: ${reason.name}, '
      'modelId: $modelId, '
      'nextCheckAt: $nextCheckAt, '
      'pendingVerification: $pendingVerification)';
}
