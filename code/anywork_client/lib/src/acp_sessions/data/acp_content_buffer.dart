part of 'acp_session_client.dart';

/// A mutable ACP reducer buffer with paged immutable display snapshots.
/// Publishing copies only changed pages and their table, so a measured text
/// update can retain earlier messages and earlier chunks of the same message.
final class _AcpContentBuffer<E> {
  static const _pageSize = 64;
  final List<E> _items = [];
  final Set<int> _dirtyPages = {};
  List<E>? _published;

  int get length => _items.length;
  E get last => _items.last;
  E operator [](int index) => _items[index];

  int indexWhere(bool Function(E) test) => _items.indexWhere(test);

  void add(E item) {
    _dirtyPages.add(_items.length ~/ _pageSize);
    _items.add(item);
  }

  void operator []=(int index, E item) {
    _items[index] = item;
    _dirtyPages.add(index ~/ _pageSize);
  }

  void removeAt(int index) {
    _items.removeAt(index);
    for (
      var page = index ~/ _pageSize;
      page <= _items.length ~/ _pageSize;
      page++
    ) {
      _dirtyPages.add(page);
    }
  }

  List<E> snapshot() {
    if (_dirtyPages.isEmpty) return _published ?? const <Never>[];
    final previous = _published;
    if (_items.length <= _pageSize) {
      _dirtyPages.clear();
      return _published = List.unmodifiable(_items);
    }
    final pages = List<List<E>>.generate(
      (_items.length + _pageSize - 1) ~/ _pageSize,
      (page) {
        if (!_dirtyPages.contains(page)) {
          return previous is _AcpContentSnapshot<E>
              ? previous.pages[page]
              : previous!;
        }
        final start = page * _pageSize;
        final end = (start + _pageSize).clamp(0, _items.length);
        return _items.sublist(start, end);
      },
      growable: false,
    );
    _dirtyPages.clear();
    return _published = _AcpContentSnapshot(pages, _items.length);
  }
}

final class _AcpContentSnapshot<E> extends ListBase<E> {
  _AcpContentSnapshot(this.pages, this.length);

  // The table and pages are owned by snapshots and never mutated after capture.
  final List<List<E>> pages;

  @override
  final int length;

  @override
  set length(int value) => throw UnsupportedError('Immutable ACP content');

  @override
  E operator [](int index) {
    RangeError.checkValidIndex(index, this);
    return pages[index ~/ _AcpContentBuffer._pageSize][index %
        _AcpContentBuffer._pageSize];
  }

  @override
  void operator []=(int index, E value) =>
      throw UnsupportedError('Immutable ACP content');
}
