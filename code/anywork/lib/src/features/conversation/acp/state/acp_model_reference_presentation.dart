/// Display-only API reference price, not an ACP charge.
final class AcpReferenceRatePresentation {
  const AcpReferenceRatePresentation(this.input, this.output, this.source);

  final String input;
  final String output;
  final String source;
}

final class AcpModelReferencePresentation {
  const AcpModelReferencePresentation({
    this.quote,
    this.planner,
    this.executor,
  });

  final AcpReferenceRatePresentation? quote;
  final AcpReferenceRatePresentation? planner;
  final AcpReferenceRatePresentation? executor;
}
