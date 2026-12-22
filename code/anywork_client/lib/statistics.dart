/// Immutable model-performance domain and its application-instance repository contract.
library;

export 'src/statistics/domain/statistics_models.dart';
export 'src/statistics/domain/statistics_failure.dart';
export 'src/statistics/domain/statistics_repository.dart';
export 'src/statistics/agent/data/agent_statistics_repository_impl.dart'
    show agentStatisticsStateFromObservation;
export 'src/statistics/agent/domain/agent_statistics_models.dart';
export 'src/statistics/agent/domain/agent_statistics_repository.dart';
export 'src/statistics/agent/domain/token_speed_snapshot.dart';
export 'src/models/failure_models.dart' show StudioFailure, StudioFailureCode;
export 'src/lifecycle/close_report.dart' show CloseReport;
