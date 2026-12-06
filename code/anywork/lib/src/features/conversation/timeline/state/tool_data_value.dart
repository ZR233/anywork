/// JSON supplied by the producer. Explicit null differs from no producer data.
sealed class ToolDataArtifact {
  const ToolDataArtifact();
}

final class ToolDataArtifactAbsent extends ToolDataArtifact {
  const ToolDataArtifactAbsent();
}

final class ToolDataArtifactPresent extends ToolDataArtifact {
  const ToolDataArtifactPresent(this.value);

  final Object? value;
}

final class ToolDataArtifactInvalid extends ToolDataArtifact {
  const ToolDataArtifactInvalid(this.message);

  final String message;
}
