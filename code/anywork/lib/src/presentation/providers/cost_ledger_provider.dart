import 'package:flutter_riverpod/flutter_riverpod.dart';

import '../../app/app_graph.dart';
import '../../domain/models/cost_ledger.dart';

final costLedgerProvider = FutureProvider.autoDispose
    .family<CostLedgerProjection, CostLedgerQuery>((ref, query) {
      final ledger = ref.watch(appGraphProvider).costLedger;
      if (ledger == null) throw UnsupportedError('Cost ledger is unavailable');
      return ledger.readCostLedger(query);
    });
