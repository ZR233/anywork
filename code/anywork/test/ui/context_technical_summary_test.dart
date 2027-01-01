import 'package:anywork/src/app/theme/material3_theme.dart';
import 'package:anywork/src/features/agent_info/widgets/agent_statistics_history_dialog.dart';
import 'package:anywork/src/l10n/app_localizations.dart';
import 'package:anywork/src/presentation/providers/agent_statistics_providers.dart';
import 'package:anywork/src/presentation/providers/account_domains.dart';
import 'package:anywork/src/shared/context_technical_summary.dart';
import 'package:anywork/src/shared/studio_hover_detail.dart';
import 'package:anywork_client/lifecycle.dart';
import 'package:anywork_client/statistics.dart';
import 'package:anywork_client/statistics_ports.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

Widget _wrap(Widget child, {Locale locale = const Locale('en')}) => MaterialApp(
  theme: pureStudioTheme(locale: locale),
  locale: locale,
  localizationsDelegates: [
    AppLocalizations.delegate,
    ...GlobalMaterialLocalizations.delegates,
  ],
  supportedLocales: AppLocalizations.supportedLocales,
  home: Scaffold(body: SingleChildScrollView(child: child)),
);

Future<TestGesture> _hover(WidgetTester tester, Finder target) async {
  final mouse = await tester.createGesture(kind: PointerDeviceKind.mouse);
  await mouse.addPointer(location: Offset.zero);
  await mouse.moveTo(tester.getCenter(target));
  await tester.pump(const Duration(milliseconds: 500));
  return mouse;
}

const _hoverTriggerKey = ValueKey('technical_summary_hover_trigger');

Widget _withHoverParent(Widget summary) => _wrap(
  StudioHoverDetail(
    child: const SizedBox(key: _hoverTriggerKey, width: 80, height: 24),
    detailBuilder: (_) => summary,
  ),
);

final class _HistoryFakePort implements AgentStatisticsPort {
  _HistoryFakePort(this.records);

  final List<AgentStatisticsRecord> records;
  final List<HistoryQuery> queries = [];

  @override
  Future<AgentStatisticsQueryResult<CostSummary>> readCost(AgentKey agent) =>
      Future.value(AgentStatisticsFound(CostSummary.empty));

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsSnapshot>> readSnapshot(
    AgentKey agent,
  ) => Future.value(AgentStatisticsNotFound(agent));

  @override
  Future<AgentStatisticsQueryResult<AgentStatisticsPage>> readHistory(
    AgentKey agent,
    HistoryQuery query,
  ) async {
    queries.add(query);
    final filtered = records.where((record) {
      if (query.field case final field?) {
        return record.observation.fieldIssues.any((i) => i.field == field);
      }
      if (query.missingOnly) {
        return record.observation.fieldIssues.isNotEmpty;
      }
      return true;
    }).toList();
    var start = 0;
    if (query.cursor case final cursor?) {
      final idx = filtered.indexWhere(
        (r) => r.observation.recordId == cursor.recordId,
      );
      start = idx < 0 ? filtered.length : idx + 1;
    }
    final slice = filtered.skip(start).take(query.limit).toList();
    return AgentStatisticsFound(
      AgentStatisticsPage(
        items: slice,
        nextCursor: slice.length == query.limit ? slice.last.cursor : null,
      ),
    );
  }
}

void main() {
  testWidgets('S1: unreported cache pairs hide while known counters remain', (
    tester,
  ) async {
    await tester.pumpWidget(
      _wrap(
        const ContextTechnicalSummary(
          input: KnownCounter(
            known: 100,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          output: KnownCounter(
            known: 20,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          reasoning: KnownCounter(
            known: 5,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          calls: KnownCounter(
            known: 1,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          native: true,
          cacheUsage: NativeCacheUsage(
            sampleCount: 0,
            applicableCount: 1,
            unreportedCount: 1,
            incomplete: true,
            reasons: [CoverageReason.providerUnreported],
          ),
        ),
      ),
    );
    expect(find.text('100'), findsOneWidget);
    expect(find.text('20'), findsOneWidget);
    expect(find.text('5'), findsOneWidget);
    expect(find.text('Cache hit rate'), findsNothing);
    expect(find.text('0/1 · Unreported'), findsNothing);
    expect(find.textContaining('Partial'), findsNothing);

    await tester.pumpWidget(
      _wrap(
        const ContextTechnicalSummary(
          native: true,
          cacheUsage: NativeCacheUsage(
            sampleCount: 1,
            applicableCount: 1,
            inputTokens: 100,
            readTokens: 0,
          ),
        ),
      ),
    );
    expect(find.text('Cache hit rate'), findsOneWidget);
    expect(find.text('0%'), findsOneWidget);

    await tester.pumpWidget(
      _wrap(
        const ContextTechnicalSummary(
          native: true,
          cacheUsage: NativeCacheUsage(
            sampleCount: 1,
            applicableCount: 1,
            inputTokens: 0,
            readTokens: 0,
          ),
        ),
      ),
    );
    expect(find.text('Cache hit rate'), findsNothing);
    expect(find.text('—'), findsNothing);
  });

  testWidgets('S2: unknown optional reasoning hides while explicit 0 stays', (
    tester,
  ) async {
    await tester.pumpWidget(
      _wrap(
        const ContextTechnicalSummary(
          input: KnownCounter(
            known: 50,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          output: KnownCounter(
            known: 10,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          reasoning: KnownCounter(
            applicable: 2,
            reasons: [CoverageReason.providerUnreported],
          ),
          native: true,
        ),
      ),
    );
    expect(find.text('Reasoning tokens'), findsNothing);
    expect(find.text('—'), findsNothing);

    await tester.pumpWidget(
      _wrap(
        const ContextTechnicalSummary(
          input: KnownCounter(
            known: 50,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          reasoning: KnownCounter(
            known: 0,
            completeness: StatisticsCompleteness.complete,
            covered: 1,
            applicable: 1,
          ),
          native: true,
        ),
      ),
    );
    expect(find.text('Reasoning tokens'), findsOneWidget);
    expect(find.text('0'), findsOneWidget);
    expect(find.textContaining('Unreported'), findsNothing);
  });

  testWidgets(
    'S3/S4: partial ratio, N/A, overflow, and invalid >100% cache hit rate guard',
    (tester) async {
      UsageField? clickedField;
      await tester.pumpWidget(
        _withHoverParent(
          ContextTechnicalSummary(
            input: const KnownCounter(
              known: 250,
              completeness: StatisticsCompleteness.partial,
              covered: 2,
              applicable: 3,
              reasons: [CoverageReason.nonTerminal],
            ),
            output: const KnownCounter(
              overflow: true,
              covered: 1,
              applicable: 2,
              reasons: [CoverageReason.overflow],
            ),
            reasoning: const KnownCounter(
              reasons: [CoverageReason.notApplicable],
            ),
            native: true,
            cacheUsage: const NativeCacheUsage(
              sampleCount: 1,
              applicableCount: 2,
              inputTokens: 100,
              readTokens: 120, // invalid >100% must display —
              invalidCount: 1,
              incomplete: true,
              reasons: [CoverageReason.invalid],
            ),
            onInspectField: (field) => clickedField = field,
          ),
        ),
      );
      final mouse = await _hover(tester, find.byKey(_hoverTriggerKey));
      addTearDown(mouse.removePointer);
      expect(find.text('250'), findsOneWidget);
      expect(find.text('2/3 · Non-terminal'), findsNothing);
      await mouse.moveTo(tester.getCenter(find.text('250')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('2/3 · Non-terminal'), findsOneWidget);
      final bubble = find.byKey(const ValueKey('context_coverage_tooltip'));
      final bubbleRect = tester.getRect(bubble);
      final viewport = tester.view.physicalSize / tester.view.devicePixelRatio;
      expect(bubbleRect.width, lessThan(viewport.width / 2));
      expect(bubbleRect.left, greaterThanOrEqualTo(0));
      expect(bubbleRect.right, lessThanOrEqualTo(viewport.width));
      expect(
        bubbleRect.right,
        lessThan(tester.getRect(find.text('Input')).left),
      );
      expect(find.text('1/2 · Overflow'), findsNothing);
      expect(find.text('N/A'), findsNothing);
      expect(find.textContaining('120%'), findsNothing);

      await mouse.moveTo(tester.getCenter(find.text('Output')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('2/3 · Non-terminal'), findsNothing);
      expect(find.text('1/2 · Overflow'), findsOneWidget);
      expect(find.text('250'), findsOneWidget);
      await mouse.moveTo(tester.getCenter(find.text('250')));
      await tester.pump(const Duration(milliseconds: 500));
      await tester.tap(find.text('250'));
      expect(clickedField, UsageField.input);
    },
  );

  testWidgets('unknown optional fields and empty cost sides are omitted', (
    tester,
  ) async {
    await tester.pumpWidget(
      _wrap(
        const ContextTechnicalSummary(
          reasoning: KnownCounter(
            applicable: 3,
            reasons: [CoverageReason.providerUnreported],
          ),
          calls: KnownCounter(
            applicable: 3,
            reasons: [CoverageReason.providerUnreported],
          ),
          costs: CostSummary(
            standard: CostTotals(
              amounts: [],
              completeness: CostCompleteness.unknown,
              coverage: CostCoverage(
                knownNonzeroRecords: 0,
                zeroCostRecords: 0,
                unknownRecords: 3,
                nativeAttempts: CostRecordCoverage(
                  knownNonzeroRecords: 0,
                  zeroCostRecords: 0,
                  unknownRecords: 3,
                  estimatedRecords: 0,
                  confirmedRecords: 0,
                  coveredBySessionReport: 0,
                ),
                acpPrompts: CostRecordCoverage.empty,
                sessionReports: [],
                arithmeticGap: false,
                recordConflict: false,
              ),
            ),
            actual: CostTotals.empty,
          ),
          native: true,
        ),
      ),
    );
    expect(find.text('Reasoning tokens'), findsNothing);
    expect(find.text('Model calls'), findsNothing);
    expect(find.text('Standard Cost'), findsNothing);
    expect(find.text('Actual Cost'), findsNothing);
    expect(find.textContaining('API attempts 0/3'), findsNothing);
    expect(find.text('Unknown'), findsNothing);
  });

  testWidgets(
    'zero and one-sided costs render independently without coverage rows',
    (tester) async {
      await tester.pumpWidget(
        _wrap(
          const ContextTechnicalSummary(
            costs: CostSummary(
              standard: CostTotals(
                amounts: [],
                completeness: CostCompleteness.completeZero,
                coverage: CostCoverage.empty,
              ),
              actual: CostTotals(
                amounts: [],
                completeness: CostCompleteness.unknown,
                coverage: CostCoverage.empty,
              ),
            ),
          ),
        ),
      );
      expect(find.text('Standard Cost'), findsOneWidget);
      expect(find.text('Actual Cost'), findsNothing);
      expect(find.text('0.00'), findsOneWidget);

      await tester.pumpWidget(
        _withHoverParent(
          const ContextTechnicalSummary(
            costs: CostSummary(
              standard: CostTotals(
                amounts: [],
                completeness: CostCompleteness.partial,
                coverage: CostCoverage(
                  knownNonzeroRecords: 0,
                  zeroCostRecords: 1,
                  unknownRecords: 2,
                  nativeAttempts: CostRecordCoverage(
                    knownNonzeroRecords: 0,
                    zeroCostRecords: 1,
                    unknownRecords: 2,
                    estimatedRecords: 0,
                    confirmedRecords: 0,
                    coveredBySessionReport: 0,
                  ),
                  acpPrompts: CostRecordCoverage.empty,
                  sessionReports: [],
                  arithmeticGap: false,
                  recordConflict: false,
                ),
              ),
              actual: CostTotals(
                amounts: [],
                completeness: CostCompleteness.unknown,
                coverage: CostCoverage.empty,
              ),
            ),
          ),
        ),
      );
      final zeroMouse = await _hover(tester, find.byKey(_hoverTriggerKey));
      expect(find.text('Standard Cost'), findsOneWidget);
      expect(find.text('Actual Cost'), findsNothing);
      expect(find.text('0.00'), findsOneWidget);
      expect(find.text('Unknown'), findsNothing);
      expect(find.text('Standard Cost: API attempts 1/3'), findsNothing);
      await zeroMouse.moveTo(tester.getCenter(find.text('Standard Cost')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('Standard Cost: API attempts 1/3'), findsOneWidget);
      await zeroMouse.removePointer();

      await tester.pumpWidget(
        _withHoverParent(
          const ContextTechnicalSummary(
            input: KnownCounter(
              known: 5,
              completeness: StatisticsCompleteness.complete,
              covered: 1,
              applicable: 1,
            ),
            costs: CostSummary(
              standard: CostTotals(
                amounts: [CurrencyTotal(currency: 'USD', knownAmount: '1.25')],
                completeness: CostCompleteness.complete,
                coverage: CostCoverage(
                  knownNonzeroRecords: 0,
                  zeroCostRecords: 0,
                  unknownRecords: 3,
                  nativeAttempts: CostRecordCoverage(
                    knownNonzeroRecords: 0,
                    zeroCostRecords: 0,
                    unknownRecords: 3,
                    estimatedRecords: 0,
                    confirmedRecords: 0,
                    coveredBySessionReport: 0,
                  ),
                  acpPrompts: CostRecordCoverage.empty,
                  sessionReports: [],
                  arithmeticGap: false,
                  recordConflict: false,
                ),
              ),
              actual: CostTotals(
                amounts: [],
                completeness: CostCompleteness.unknown,
                coverage: CostCoverage.empty,
              ),
            ),
          ),
        ),
      );
      final costMouse = await _hover(tester, find.byKey(_hoverTriggerKey));
      addTearDown(costMouse.removePointer);
      expect(find.text('Standard Cost'), findsOneWidget);
      expect(find.textContaining('1.25'), findsOneWidget);
      expect(find.text('Actual Cost'), findsNothing);
      expect(find.text('Unknown'), findsNothing);
      expect(find.textContaining('API attempts 0/3'), findsNothing);
      expect(find.text('Standard Cost: API attempts 0/3'), findsNothing);
      await costMouse.moveTo(tester.getCenter(find.text('Standard Cost')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('Standard Cost: API attempts 0/3'), findsOneWidget);
      await costMouse.moveTo(tester.getCenter(find.text('5')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('Standard Cost: API attempts 0/3'), findsNothing);
      expect(find.text('5'), findsOneWidget);

      await tester.pumpWidget(
        _wrap(
          const ContextTechnicalSummary(
            costs: CostSummary(
              standard: CostTotals(
                amounts: [],
                completeness: CostCompleteness.unknown,
                coverage: CostCoverage.empty,
              ),
              actual: CostTotals(
                amounts: [CurrencyTotal(currency: 'EUR', knownAmount: '2.50')],
                completeness: CostCompleteness.partial,
                coverage: CostCoverage.empty,
              ),
            ),
          ),
        ),
      );
      expect(find.text('Standard Cost'), findsNothing);
      expect(find.text('Actual Cost'), findsOneWidget);
      expect(find.textContaining('2.50'), findsOneWidget);
    },
  );

  testWidgets(
    'S7: liveGap stays separate from cumulative totals; admissionGaps renders count and IDs',
    (tester) async {
      await tester.pumpWidget(
        _wrap(
          const ContextTechnicalSummary(
            input: KnownCounter(
              known: 100,
              completeness: StatisticsCompleteness.complete,
              covered: 1,
              applicable: 1,
            ),
            liveGap: true,
            native: true,
          ),
        ),
      );
      expect(find.byKey(const ValueKey('context_live_gap')), findsOneWidget);
      expect(
        find.byKey(const ValueKey('context_admission_gaps')),
        findsNothing,
      );
      expect(find.text('100'), findsOneWidget);
      expect(find.textContaining('Ledger gap'), findsNothing);

      await tester.pumpWidget(
        _withHoverParent(
          const ContextTechnicalSummary(
            input: KnownCounter(
              known: 100,
              completeness: StatisticsCompleteness.partial,
              covered: 1,
              applicable: 1,
              reasons: [CoverageReason.ledgerAdmissionGap],
            ),
            costPartial: true,
            gapsStale: true,
            admissionGaps: [
              AdmissionGapSummary(
                reason: AdmissionGapReason.queueFull,
                count: 2,
                firstAt: 1700000000,
                lastAt: 1700000005,
                recentRecordIds: ['inf-a', 'inf-b'],
              ),
              AdmissionGapSummary(
                scope: AdmissionGapScope.session,
                reason: AdmissionGapReason.queueBytes,
                count: 5,
                firstAt: 1700000000,
                lastAt: 1700000008,
              ),
              AdmissionGapSummary(
                scope: AdmissionGapScope.global,
                reason: AdmissionGapReason.overflow,
                count: 9,
                firstAt: 1700000000,
                lastAt: 1700000009,
              ),
            ],
            costs: CostSummary(
              standard: CostTotals(
                amounts: [],
                completeness: CostCompleteness.unknown,
                coverage: CostCoverage(
                  knownNonzeroRecords: 0,
                  zeroCostRecords: 0,
                  unknownRecords: 1,
                  nativeAttempts: CostRecordCoverage(
                    knownNonzeroRecords: 0,
                    zeroCostRecords: 0,
                    unknownRecords: 1,
                    estimatedRecords: 0,
                    confirmedRecords: 0,
                    coveredBySessionReport: 0,
                  ),
                  acpPrompts: CostRecordCoverage.empty,
                  sessionReports: [],
                  arithmeticGap: false,
                  recordConflict: false,
                ),
              ),
              actual: CostTotals(
                amounts: [],
                coverage: CostCoverage.empty,
                completeness: CostCompleteness.completeZero,
              ),
            ),
            native: true,
          ),
        ),
      );
      final mouse = await _hover(tester, find.byKey(_hoverTriggerKey));
      addTearDown(mouse.removePointer);
      expect(
        find.byKey(const ValueKey('context_admission_gaps')),
        findsOneWidget,
      );
      expect(find.byKey(const ValueKey('context_gaps_stale')), findsOneWidget);
      expect(find.text('Gap summary refreshing'), findsOneWidget);
      expect(find.text('Ledger gap'), findsNothing);
      expect(find.textContaining('1/1'), findsNothing);
      await mouse.moveTo(tester.getCenter(find.text('100')));
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('Ledger gap'), findsOneWidget);
      await mouse.moveTo(
        tester.getCenter(find.text('Ledger gap (2) · Queue full')),
      );
      await tester.pump(const Duration(milliseconds: 500));
      expect(find.text('Ledger gap'), findsNothing);
      expect(find.text('Ledger gap (2) · Queue full'), findsOneWidget);
      expect(
        find.text('Ledger gap (5) · Session · Queue bytes limit'),
        findsOneWidget,
      );
      expect(
        find.text('Ledger gap (9) · Global · Counter overflow'),
        findsOneWidget,
      );
      expect(find.textContaining('inf-a, inf-b'), findsOneWidget);
      expect(find.text('Ledger records missing'), findsNothing);
      expect(find.textContaining('API attempts 0/1'), findsNothing);
    },
  );

  testWidgets(
    'S6: AgentStatisticsHistoryDialog pages with nextCursor, filters issues, and omits raw payloads',
    (tester) async {
      const agent = AgentKey(sessionId: 's1', agentId: 'a1');
      final port = _HistoryFakePort([
        AgentStatisticsRecord(
          recordedAt: 100,
          kind: StatisticsRecordKind.native,
          observation: TerminalObservation(
            recordId: 'inf-1',
            unit: ObservationUnit.apiAttempt,
            source: StatisticsSource.nativeApi,
            outcome: ObservationOutcome.succeeded,
            completedAt: 1700000001,
            accountId: 'acc-1',
            configuredModel: 'model-x',
            purpose: 'main',
            usage: const UsageCounters(
              inputTokens: 100,
              outputTokens: 20,
              cacheWriteTokens: 5,
              totalTokens: 125,
            ),
            timing: const TimingObservation(),
            usageStatus: UsageReportStatus.partial,
            evidence: StatisticsEvidence.measured,
            costs: const UsageCosts(
              standard: CostAssessment(
                value: CostValue.unknown(CostUnknownReason.missingUsage),
              ),
              actual: CostAssessment(
                value: CostValue.zero(
                  ZeroCostReason.subscriptionIncluded,
                  CostEvidence.billingPolicy,
                ),
              ),
            ),
            fieldIssues: const [
              FieldDiagnostic(
                field: UsageField.reasoning,
                reason: CoverageReason.providerUnreported,
              ),
            ],
          ),
        ),
        AgentStatisticsRecord(
          recordedAt: 90,
          kind: StatisticsRecordKind.native,
          observation: TerminalObservation(
            recordId: 'inf-2',
            unit: ObservationUnit.apiAttempt,
            source: StatisticsSource.nativeApi,
            outcome: ObservationOutcome.cancelled,
            completedAt: 1700000000,
            usage: const UsageCounters(),
            timing: const TimingObservation(),
            usageStatus: UsageReportStatus.missing,
            evidence: StatisticsEvidence.measured,
            costs: const UsageCosts(
              standard: CostAssessment(
                value: CostValue.unknown(CostUnknownReason.missingUsage),
              ),
              actual: CostAssessment(
                value: CostValue.unknown(CostUnknownReason.missingUsage),
              ),
            ),
            fieldIssues: const [
              FieldDiagnostic(
                field: UsageField.input,
                reason: CoverageReason.cancelledBeforeUsage,
              ),
            ],
          ),
        ),
      ]);
      final repo = createAgentStatisticsRepository(port: port, owner: 'test');
      addTearDown(
        () => repo.close(budget: ClientCloseBudget(const Duration(seconds: 1))),
      );

      await tester.pumpWidget(
        ProviderScope(
          overrides: [
            agentStatisticsRepositoryProvider.overrideWithValue(repo),
            accountDisplayNamesProvider.overrideWithValue(const {
              'acc-1': 'Example account',
            }),
          ],
          child: _wrap(
            const AgentStatisticsHistoryDialog(
              agent: agent,
              initialMissingOnly: true,
              pageSize: 1,
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();
      expect(find.text('inf-1'), findsOneWidget);
      expect(find.text('Example account / model-x'), findsOneWidget);
      expect(find.textContaining('acc-1'), findsNothing);
      expect(find.textContaining('Cache write: 5'), findsOneWidget);
      expect(find.textContaining('Total: 125'), findsOneWidget);
      expect(find.textContaining('Missing usage'), findsOneWidget);
      expect(
        find.textContaining('No additional charge (included)'),
        findsOneWidget,
      );
      expect(find.text('Reasoning · Unreported'), findsOneWidget);

      await tester.tap(find.text('Load more'));
      await tester.pumpAndSettle();
      expect(find.text('inf-2'), findsOneWidget);
      expect(find.text('Input · Cancelled before usage'), findsOneWidget);
      expect(port.queries.first.missingOnly, isTrue);
      expect(port.queries.last.cursor?.recordId, 'inf-1');
    },
  );
}
