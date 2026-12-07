import 'package:anywork/src/features/conversation/timeline/state/chat_payload_reading.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('opaque toolData never grants resource discovery', () {
    const fake = <String, Object>{
      'resourceId': 'hidden-id',
      'bytes': 11,
      'mediaType': 'text/plain',
    };
    final leaves = chatResourceLeaves({
      'toolData': {
        'resourceId': 'hidden-id',
        'bytes': 11,
        'mediaType': 'text/plain',
        'nested': {'value': fake},
      },
      'receiptRef': fake,
      'toolDataRef': {
        'resourceId': 'public-json',
        'bytes': 12,
        'mediaType': 'application/json',
      },
    }).toList();
    expect(leaves.map((leaf) => leaf.path), ['/toolDataRef']);
    expect(leaves.single.resource.resourceId, 'public-json');
  });

  test('malformed resource-shaped objects are never exposed', () {
    for (final bad in [
      {'resourceId': 'x', 'bytes': 1, 'mediaType': 'text/plain', 'extra': true},
      {'resourceId': 'x', 'bytes': 0, 'mediaType': 'text/plain'},
      {'resourceId': 'x', 'bytes': '1', 'mediaType': 'text/plain'},
    ]) {
      expect(chatResourceLeaves({'stdoutRef': bad}), isEmpty);
    }
  });
}
