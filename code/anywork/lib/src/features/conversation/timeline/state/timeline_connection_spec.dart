import 'package:anywork/src/l10n/app_localizations.dart';

enum TimelineConnectionScope { model, ssh, generic }

enum TimelineConnectionOutcome { recovered, reconnecting, disconnected }

final class TimelineConnectionKv {
  const TimelineConnectionKv({
    required this.label,
    required this.value,
    this.monospace = false,
  });

  final String label;
  final String value;
  final bool monospace;
}

final class TimelineConnectionTraceStep {
  const TimelineConnectionTraceStep({
    required this.isReconnected,
    required this.title,
    this.meta,
    this.timestampMs,
  });

  final bool isReconnected;
  final String title;
  final String? meta;
  final int? timestampMs;
}

final class TimelineConnectionSpec {
  const TimelineConnectionSpec({
    required this.scope,
    required this.outcome,
    required this.isPairedIncident,
    required this.title,
    required this.pills,
    required this.details,
    required this.traceSteps,
    this.reasonSummary,
    this.rawDiagnostic,
  });

  final TimelineConnectionScope scope;
  final TimelineConnectionOutcome outcome;
  final bool isPairedIncident;
  final String title;
  final String? reasonSummary;
  final List<String> pills;
  final List<TimelineConnectionKv> details;
  final List<TimelineConnectionTraceStep> traceSteps;
  final String? rawDiagnostic;

  bool get hasExpandableContent =>
      details.isNotEmpty ||
      traceSteps.length > 1 ||
      (rawDiagnostic != null && rawDiagnostic!.isNotEmpty);

  static TimelineConnectionSpec fromData(
    AppLocalizations l10n,
    Map<String, Object?> data,
  ) {
    final scopeRaw = _nonEmptyString(data['scope']);
    final scope = switch (scopeRaw) {
      'model' => TimelineConnectionScope.model,
      'ssh' => TimelineConnectionScope.ssh,
      _ => TimelineConnectionScope.generic,
    };
    final stateRaw = _nonEmptyString(data['state']);
    final recoverable = data['recoverable'] == true;
    final outcome = switch (stateRaw) {
      'reconnected' => TimelineConnectionOutcome.recovered,
      _ when recoverable => TimelineConnectionOutcome.reconnecting,
      _ => TimelineConnectionOutcome.disconnected,
    };

    final rawEvents = data['events'] is List<Object?>
        ? (data['events'] as List<Object?>)
              .whereType<Map<Object?, Object?>>()
              .map((entry) => Map<String, Object?>.from(entry))
              .toList(growable: false)
        : const <Map<String, Object?>>[];
    final hasDisconnectStep = rawEvents.any(
      (event) => _nonEmptyString(event['state']) == 'disconnected',
    );
    final hasReconnectStep = rawEvents.any(
      (event) => _nonEmptyString(event['state']) == 'reconnected',
    );
    final isPairedIncident =
        data['incidentResolved'] == true ||
        (hasDisconnectStep && hasReconnectStep);

    final transport = _nonEmptyString(data['transport']);
    final fallbackTransport = _nonEmptyString(data['fallbackTransport']);
    final transportLabel = transportTransitionLabel(
      transport,
      fallbackTransport,
    );
    final attempt = _intValue(data['attempt']);
    final maxAttempts = _intValue(data['maxAttempts']);
    final durationMs = _intValue(data['durationMs']);
    final target = _nonEmptyString(data['target']);
    final code = _nonEmptyString(data['code']);
    final reasonKind = _nonEmptyString(data['reasonKind']);
    final rawDiagnostic = _nonEmptyString(data['reason']);

    final title = switch ((outcome, scope, isPairedIncident)) {
      (
        TimelineConnectionOutcome.recovered,
        TimelineConnectionScope.model,
        true,
      ) =>
        l10n.timelineConnectionModelIncidentRecovered,
      (
        TimelineConnectionOutcome.recovered,
        TimelineConnectionScope.ssh,
        true,
      ) =>
        l10n.timelineConnectionSshIncidentRecovered,
      (
        TimelineConnectionOutcome.recovered,
        TimelineConnectionScope.generic,
        true,
      ) =>
        l10n.timelineConnectionGenericIncidentRecovered,
      (
        TimelineConnectionOutcome.recovered,
        TimelineConnectionScope.model,
        false,
      ) =>
        l10n.timelineConnectionModelReconnected,
      (
        TimelineConnectionOutcome.recovered,
        TimelineConnectionScope.ssh,
        false,
      ) =>
        l10n.timelineConnectionSshReconnected,
      (
        TimelineConnectionOutcome.recovered,
        TimelineConnectionScope.generic,
        false,
      ) =>
        l10n.timelineConnectionGenericReconnected,
      (
        TimelineConnectionOutcome.reconnecting,
        TimelineConnectionScope.model,
        _,
      ) =>
        l10n.timelineConnectionModelReconnecting,
      (
        TimelineConnectionOutcome.reconnecting,
        TimelineConnectionScope.ssh,
        _,
      ) =>
        l10n.timelineConnectionSshDisconnected,
      (
        TimelineConnectionOutcome.reconnecting,
        TimelineConnectionScope.generic,
        _,
      ) =>
        l10n.timelineConnectionGenericDisconnected,
      (
        TimelineConnectionOutcome.disconnected,
        TimelineConnectionScope.model,
        _,
      ) =>
        l10n.timelineConnectionModelDisconnected,
      (
        TimelineConnectionOutcome.disconnected,
        TimelineConnectionScope.ssh,
        _,
      ) =>
        l10n.timelineConnectionSshDisconnected,
      (
        TimelineConnectionOutcome.disconnected,
        TimelineConnectionScope.generic,
        _,
      ) =>
        l10n.timelineConnectionGenericDisconnected,
    };

    final reasonSummary = localizedReasonKind(l10n, reasonKind);

    final pills = <String>[
      if (transportLabel != null) transportLabel else ?target,
    ];
    if (attempt != null && attempt > 0) {
      if (outcome == TimelineConnectionOutcome.recovered) {
        pills.add(l10n.timelineConnectionPillRetryCount(attempt));
      } else if (maxAttempts != null && maxAttempts > 0) {
        pills.add(
          l10n.timelineConnectionPillAttemptProgress(attempt, maxAttempts),
        );
      } else {
        pills.add(l10n.timelineConnectionAttemptSingle(attempt));
      }
    } else if (outcome == TimelineConnectionOutcome.reconnecting) {
      pills.add(l10n.timelineConnectionPillRecoverable);
    } else if (outcome == TimelineConnectionOutcome.disconnected) {
      pills.add(l10n.timelineConnectionPillUnrecoverable);
    }
    final durationLabel = formatConnectionDuration(l10n, durationMs);
    if (durationLabel != null) {
      pills.add(durationLabel);
    }

    final scopeLabel = switch (scope) {
      TimelineConnectionScope.model => l10n.timelineConnectionScopeModel,
      TimelineConnectionScope.ssh => l10n.timelineConnectionScopeSsh,
      TimelineConnectionScope.generic => l10n.timelineConnectionScopeGeneric,
    };
    final statusLabel = switch (outcome) {
      TimelineConnectionOutcome.recovered =>
        l10n.timelineConnectionStatusRecovered,
      TimelineConnectionOutcome.reconnecting =>
        l10n.timelineConnectionStatusRetrying,
      TimelineConnectionOutcome.disconnected =>
        l10n.timelineConnectionStatusFailed,
    };

    final details = <TimelineConnectionKv>[
      TimelineConnectionKv(
        label: l10n.timelineConnectionFieldScope,
        value: scopeLabel,
      ),
      if (transportLabel != null)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldTransport,
          value: transportLabel,
          monospace: true,
        ),
      if (attempt != null && attempt > 0)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldAttempts,
          value: (maxAttempts != null && maxAttempts > 0)
              ? l10n.timelineConnectionAttemptSummary(attempt, maxAttempts)
              : l10n.timelineConnectionAttemptSingle(attempt),
        ),
      if (durationLabel != null)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldDuration,
          value: durationLabel,
        ),
      if (target != null)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldTarget,
          value: target,
          monospace: true,
        ),
      if (code != null)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldCode,
          value: code,
          monospace: true,
        ),
      TimelineConnectionKv(
        label: l10n.timelineConnectionFieldStatus,
        value: statusLabel,
      ),
    ];

    final traceSteps = rawEvents.length > 1
        ? rawEvents
              .map((event) => _buildTraceStep(l10n, scope: scope, event: event))
              .toList(growable: false)
        : const <TimelineConnectionTraceStep>[];

    return TimelineConnectionSpec(
      scope: scope,
      outcome: outcome,
      isPairedIncident: isPairedIncident,
      title: title,
      reasonSummary: reasonSummary,
      pills: pills,
      details: details,
      traceSteps: traceSteps,
      rawDiagnostic: rawDiagnostic,
    );
  }

  static List<TimelineConnectionKv> buildLiveDetails(
    AppLocalizations l10n, {
    String? transport,
    String? fallbackTransport,
    int? attempt,
    int? maxAttempts,
    String? reasonKind,
  }) {
    final transportLabel = transportTransitionLabel(
      transport,
      fallbackTransport,
    );
    final reasonSummary = localizedReasonKind(l10n, reasonKind);
    return <TimelineConnectionKv>[
      TimelineConnectionKv(
        label: l10n.timelineConnectionFieldScope,
        value: l10n.timelineConnectionScopeModel,
      ),
      if (transportLabel != null)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldTransport,
          value: transportLabel,
          monospace: true,
        ),
      if (attempt != null && attempt > 0)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldAttempts,
          value: (maxAttempts != null && maxAttempts > 0)
              ? l10n.timelineConnectionAttemptSummary(attempt, maxAttempts)
              : l10n.timelineConnectionAttemptSingle(attempt),
        ),
      if (reasonSummary != null)
        TimelineConnectionKv(
          label: l10n.timelineConnectionFieldStatus,
          value: reasonSummary,
        ),
    ];
  }

  static String? localizedReasonKind(
    AppLocalizations l10n,
    String? reasonKind,
  ) => switch (_nonEmptyString(reasonKind)) {
    'connectionLimitReached' => l10n.timelineConnectionReasonConnectionLimit,
    'timeout' => l10n.timelineConnectionReasonTimeout,
    'connectionReset' => l10n.timelineConnectionReasonReset,
    'serviceUnavailable' => l10n.timelineConnectionReasonServiceUnavailable,
    'partialStream' => l10n.timelineConnectionReasonPartialStream,
    'transportError' => l10n.timelineConnectionReasonTransportError,
    'sshDisconnected' => l10n.timelineConnectionReasonSshDisconnected,
    'sshConnectionFailed' => l10n.timelineConnectionReasonSshFailed,
    _ => null,
  };

  static String? transportShortLabel(String? transport) {
    final value = _nonEmptyString(transport);
    if (value == null) return null;
    final lower = value.toLowerCase();
    if (lower == 'websocket' || lower == 'ws') return 'WS';
    if (lower == 'http') return 'HTTP';
    if (lower == 'httpsse' || lower == 'http_sse' || lower == 'sse') {
      return 'SSE';
    }
    if (lower == 'ssh') return 'SSH';
    return value;
  }

  static String? transportTransitionLabel(
    String? transport,
    String? fallbackTransport,
  ) {
    final primary = transportShortLabel(transport);
    final fallback = transportShortLabel(fallbackTransport);
    if (primary != null && fallback != null && primary != fallback) {
      return '$primary → $fallback';
    }
    return fallback ?? primary;
  }

  static String? formatConnectionDuration(
    AppLocalizations l10n,
    int? durationMs,
  ) {
    if (durationMs == null || durationMs < 0) return null;
    if (durationMs < 60000) {
      final wholeSeconds = durationMs ~/ 1000;
      final decimal = durationMs % 1000 == 0
          ? '$wholeSeconds'
          : (durationMs / 1000).toStringAsFixed(1);
      return l10n.timelineConnectionDurationSeconds(decimal);
    }
    final totalSeconds = (durationMs / 1000).round();
    final minutes = totalSeconds ~/ 60;
    final seconds = totalSeconds % 60;
    return l10n.timelineConnectionDurationMinutesSeconds(minutes, '$seconds');
  }

  static TimelineConnectionTraceStep _buildTraceStep(
    AppLocalizations l10n, {
    required TimelineConnectionScope scope,
    required Map<String, Object?> event,
  }) {
    final isReconnected = _nonEmptyString(event['state']) == 'reconnected';
    final stepTitle = switch ((isReconnected, scope)) {
      (true, TimelineConnectionScope.model) =>
        l10n.timelineConnectionModelReconnected,
      (true, TimelineConnectionScope.ssh) =>
        l10n.timelineConnectionSshReconnected,
      (true, TimelineConnectionScope.generic) =>
        l10n.timelineConnectionGenericReconnected,
      (false, TimelineConnectionScope.model) =>
        l10n.timelineConnectionModelDisconnected,
      (false, TimelineConnectionScope.ssh) =>
        l10n.timelineConnectionSshDisconnected,
      (false, TimelineConnectionScope.generic) =>
        l10n.timelineConnectionGenericDisconnected,
    };
    final stepTransport = transportTransitionLabel(
      _nonEmptyString(event['transport']),
      _nonEmptyString(event['fallbackTransport']),
    );
    final stepAttempt = _intValue(event['attempt']);
    final stepMax = _intValue(event['maxAttempts']);
    final stepReason = localizedReasonKind(
      l10n,
      _nonEmptyString(event['reasonKind']),
    );
    final stepDuration = formatConnectionDuration(
      l10n,
      _intValue(event['durationMs']),
    );
    final parts = <String>[
      ?stepTransport,
      if (stepAttempt != null && stepAttempt > 0)
        (stepMax != null && stepMax > 0)
            ? l10n.timelineConnectionAttemptSummary(stepAttempt, stepMax)
            : l10n.timelineConnectionAttemptSingle(stepAttempt),
      ?stepReason,
      ?stepDuration,
    ];
    return TimelineConnectionTraceStep(
      isReconnected: isReconnected,
      title: stepTitle,
      meta: parts.isEmpty ? null : parts.join(' · '),
      timestampMs: _intValue(event['timestampMs']),
    );
  }

  static String? _nonEmptyString(Object? value) {
    if (value is! String) return null;
    final trimmed = value.trim();
    return trimmed.isEmpty ? null : trimmed;
  }

  static int? _intValue(Object? value) {
    if (value is int) return value;
    if (value is num) return value.toInt();
    return null;
  }
}
