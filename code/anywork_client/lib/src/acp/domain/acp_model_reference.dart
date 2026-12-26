/// Official API unit prices for comparison, not a charge by the ACP service.
final class AcpReferenceRate {
  const AcpReferenceRate(this.input, this.output, this.source);

  final String input;
  final String output;
  final String source;
}

/// A single model quote or separate planner and default executor quotes.
final class AcpModelReference {
  const AcpModelReference({
    required this.modelId,
    this.quote,
    this.planner,
    this.executor,
  });

  final String modelId;
  final AcpReferenceRate? quote;
  final AcpReferenceRate? planner;
  final AcpReferenceRate? executor;
}
