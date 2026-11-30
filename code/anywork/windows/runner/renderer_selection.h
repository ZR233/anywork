#ifndef RUNNER_RENDERER_SELECTION_H_
#define RUNNER_RENDERER_SELECTION_H_

namespace anywork {

// Checks the adapters available before the Flutter engine selects a renderer.
bool ShouldUseSkia();

}  // namespace anywork

#endif  // RUNNER_RENDERER_SELECTION_H_
