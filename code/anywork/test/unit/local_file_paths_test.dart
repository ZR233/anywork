import 'package:anywork/src/platform/local_file_paths.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:path/path.dart' as p;

void main() {
  test('local file source accepts platform absolute paths without NUL', () {
    expect(isAbsoluteLocalFilePath('relative/file.txt'), isFalse);
    expect(isAbsoluteLocalFilePath(''), isFalse);
    expect(isAbsoluteLocalFilePath('file\u0000.txt'), isFalse);
    expect(
      isAbsoluteLocalFilePath(r'C:\docs\file.txt', context: p.windows),
      isTrue,
    );
    expect(
      isAbsoluteLocalFilePath('c:/docs/file.txt', context: p.windows),
      isTrue,
    );
    expect(
      isAbsoluteLocalFilePath(r'\\server\share\file.txt', context: p.windows),
      isTrue,
    );
    expect(
      isAbsoluteLocalFilePath(r'\\?\C:\docs\file.txt', context: p.windows),
      isTrue,
    );
    expect(
      isAbsoluteLocalFilePath(r'C:relative.txt', context: p.windows),
      isFalse,
    );
    expect(isAbsoluteLocalFilePath('/docs/file.txt', context: p.posix), isTrue);
  });

  test('directory URI keeps native Windows and POSIX URI semantics', () {
    final windows = localDirectoryUri(r'C:\workspace\project', windows: true);
    expect(windows.scheme, 'file');
    expect(windows.path, contains('/C:/workspace/project'));
    final posix = localDirectoryUri('/workspace/project', windows: false);
    expect(posix.scheme, 'file');
    expect(posix.path, '/workspace/project/');
  });

  test(
    'workspace document links reject foreign authorities and device paths',
    () {
      expect(
        workspaceLinkPath('images/a%20b+c.png#preview'),
        'images/a b+c.png',
      );
      expect(workspaceLinkPath('file:///home/a.md'), '/home/a.md');
      for (final value in [
        r'C:\docs\guide.md',
        r'\\server\share\guide.md',
        r'\\?\C:\docs\guide.md',
        'https://example.org/a.png',
        '//host/file',
        'a%2fb.txt',
        'a%00.png',
      ]) {
        expect(workspaceLinkPath(value), isNull, reason: value);
      }
    },
  );
}
