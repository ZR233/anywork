import 'package:anywork_client/observation_requests.dart';
import 'package:anywork/src/rust/api/studio/observation/types.dart';
import 'package:anywork/src/infrastructure/frb/studio_api.dart';
import 'package:anywork/src/rust/api/studio/types/session_directory.dart'
    as directory_dto;
import 'package:anywork/src/rust/api/studio/types/runtime.dart' as runtime_dto;
import 'package:anywork/src/rust/api/studio/types/thread_stream.dart'
    as interaction_dto;
import 'package:anywork_client/studio_client.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('child collection FRB snapshots retain host and frozen payload', () {
    final request = StudioObservation.childInteractions.requestFor('root');
    final snapshot = directory_dto.BridgeChildInteractionsState(
      hostThreadId: 'root',
      state: directory_dto.BridgeChildInteractionsResource.ready(
        resource: runtime_dto.BridgeReadyResource(
          revision: BigInt.from(7),
          updatedAt: 43,
        ),
        value: directory_dto.BridgeChildInteractionsData(
          items: [
            interaction_dto.BridgeChildInteractionSummary(
              childThreadId: 'child',
              interactionId: 'interaction',
              kind: 'userInput',
              revision: BigInt.from(23),
              interaction: interaction_dto.BridgeInteractionRequest(
                interactionId: 'interaction',
                scope: const interaction_dto.BridgeInteractionScope(
                  threadId: 'child',
                  turnId: 'turn',
                  itemId: 'item',
                  toolId: 'tool',
                  agentPath: 'root/child',
                ),
                revision: BigInt.from(23),
                createdAt: 41,
                updatedAt: 43,
                content: interaction_dto.BridgeInteractionContent.userInput(
                  questions: const [
                    interaction_dto.BridgeUserQuestion(
                      id: 'question',
                      header: 'Credential',
                      question: 'Provide the test credential',

                      options: null,
                    ),
                  ],
                  state:
                      const interaction_dto.BridgeUserInputInteractionState.pending(
                        operationId: 'interaction',
                      ),
                ),
              ),
            ),
          ],
        ),
      ),
    );
    final decoded = decodeFrbObservationValue(
      request,
      BridgeObservationValue.childInteractions(snapshot),
    ) as ChildInteractionsStateView;
    expect(decoded.hostThreadId, 'root');
    final ready = decoded.state as ReadyObservedResource<ChildInteractionsData>;
    expect(ready.revision, 7);
    expect(ready.updatedAt, 43);
    final item = ready.value.items.single;
    expect(item.childThreadId, 'child');
    expect(item.interactionId, 'interaction');
    expect(item.revision, 23);
    expect(item.interaction.threadId, 'child');
    expect(item.interaction.turnId, 'turn');
    final question = (item.interaction.payload as UserInputInteractionPayload)
        .questions
        .single;
    expect(question.id, 'question');
    expect(question.question, 'Provide the test credential');

    final empty = decodeFrbObservationValue(
      request,
      BridgeObservationValue.childInteractions(
        directory_dto.BridgeChildInteractionsState(
          hostThreadId: 'root',
          state: directory_dto.BridgeChildInteractionsResource.ready(
            resource: runtime_dto.BridgeReadyResource(
              revision: BigInt.from(8),
              updatedAt: 49,
            ),
            value: const directory_dto.BridgeChildInteractionsData(items: []),
          ),
        ),
      ),
    ) as ChildInteractionsStateView;
    expect(empty.hostThreadId, 'root');
    final clearedReady =
        empty.state as ReadyObservedResource<ChildInteractionsData>;
    expect(clearedReady.revision, 8);
    expect(clearedReady.value.items, isEmpty);
    expect(ready.value.items, hasLength(1));
  });
}
