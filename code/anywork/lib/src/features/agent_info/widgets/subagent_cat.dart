import 'dart:async';
import 'dart:math' as math;
import 'dart:ui' as ui;

import 'package:flutter/widgets.dart';

import '../models/subagent_list_data.dart';

/// One clock per list. Only attached, moving painters subscribe to it.
/// A frame invalidates paint, never the widget tree or the agent projection.
class CatClock extends ChangeNotifier {
  Timer? _timer;
  int _frame = 0;
  int get frame => _frame;

  @override
  void addListener(VoidCallback listener) {
    super.addListener(listener);
    _timer ??= Timer.periodic(const Duration(milliseconds: 125), (_) {
      _frame = (_frame + 1) % 40;
      notifyListeners();
    });
  }

  @override
  void removeListener(VoidCallback listener) {
    super.removeListener(listener);
    if (!hasListeners) {
      _timer?.cancel();
      _timer = null;
    }
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }
}

class SubagentCat extends StatelessWidget {
  const SubagentCat({
    required this.appearance,
    required this.action,
    required this.size,
    required this.sheet,
    required this.clock,
    super.key,
  });

  final CatAppearance appearance;
  final CatAction action;
  final double size;
  final ui.Image? sheet;
  final CatClock? clock;

  @override
  Widget build(BuildContext context) => ExcludeSemantics(
    child: RepaintBoundary(
      child: CustomPaint(
        size: Size.square(size),
        painter: sheet == null
            ? null
            : _CatPainter(
                sheet!,
                appearance,
                action,
                action == CatAction.rest ? null : clock,
              ),
      ),
    ),
  );
}

class _CatPainter extends CustomPainter {
  _CatPainter(this.sheet, this.look, this.action, this.clock)
    : super(repaint: clock);

  final ui.Image sheet;
  final CatAppearance look;
  final CatAction action;
  final CatClock? clock;

  @override
  void paint(Canvas canvas, Size size) {
    final frame = clock == null ? 0 : (clock!.frame + look.offset) % 40;
    final sway = math.sin(frame * math.pi / 10);
    final sprites = _CatSprites(canvas, sheet);
    canvas.save();
    canvas.scale(size.width / 360);
    canvas.translate(3, 7);
    sprites.tail(look, sway);
    sprites.body(look);
    sprites.head(look, action, sway, blink: frame == 23);
    sprites.paws(action, frame);
    canvas.restore();
  }

  @override
  bool shouldRepaint(_CatPainter oldDelegate) =>
      oldDelegate.sheet != sheet ||
      oldDelegate.look != look ||
      oldDelegate.action != action ||
      oldDelegate.clock != clock;
}

/// The sheet packs two groups of eight 144×104 tiles per physical row.
/// Head layers start at y=0, lower layers at y=95 in the 360-unit drawing.
/// Each of the first 18 groups has one breed and eight coat colors.
class _CatSprites {
  _CatSprites(this.canvas, this.sheet);

  final Canvas canvas;
  final ui.Image sheet;
  final Paint _paint = Paint()..filterQuality = FilterQuality.none;

  void tail(CatAppearance look, double sway) {
    canvas.save();
    canvas.translate(247, 303);
    canvas.rotate(sway * .11);
    canvas.translate(-247, -303);
    _draw(look.breed, look.coat);
    canvas.restore();
  }

  void body(CatAppearance look) {
    _draw(6 + look.breed, look.coat);
    if (look.collar == 0) return;
    // The beret has a contrasting bow tie.
    final collar = look.hat == 2 && look.collar == 2 ? 32 : 26 + look.collar;
    _draw(collar, look.dye);
  }

  void head(
    CatAppearance look,
    CatAction action,
    double sway, {
    required bool blink,
  }) {
    final tilt = switch (action) {
      CatAction.search || CatAction.repair || CatAction.write => .095,
      CatAction.rest => 0.0,
      _ => .025,
    };
    final smile = switch (action) {
      CatAction.search ||
      CatAction.type ||
      CatAction.repair ||
      CatAction.write => true,
      _ => false,
    };
    canvas.save();
    canvas.translate(165, 164 + 3 * sway);
    canvas.rotate(tilt + .036 * sway);
    canvas.translate(-165, -164);
    _draw(12 + look.breed, look.coat, top: true);
    _draw(33, (smile ? 0 : 2) + (blink ? 1 : 0), top: true);
    if (look.hat != 0) _draw(17 + look.hat, look.dye, top: true);
    canvas.restore();
  }

  void paws(CatAction action, int frame) {
    final row = switch (action) {
      CatAction.search => 34,
      CatAction.type => 35,
      CatAction.repair => 36,
      CatAction.read => 37,
      CatAction.write => 38,
      CatAction.drink => 39,
      CatAction.wait || CatAction.rest => null,
    };
    if (row == null) return;
    // The reviewer turns a page only once per cycle.
    _draw(row, action == CatAction.read && frame >= 8 ? 0 : frame % 8);
  }

  void _draw(int group, int column, {bool top = false}) {
    final x = (group % 2 * 8 + column) * 144.0;
    final y = (group ~/ 2) * 104.0;
    canvas.drawImageRect(
      sheet,
      Rect.fromLTWH(x, y, 144, 104),
      Rect.fromLTWH(0, top ? 0 : 95, 360, 260),
      _paint,
    );
  }
}
