#ifndef RUNNER_LOCAL_PATH_H_
#define RUNNER_LOCAL_PATH_H_

#include <windows.h>

#include <string>

namespace anywork {

// Validates an existing local ordinary file from a channel path and prepares
// the Win32 extended-length spelling used for opening or launching it.
HRESULT PrepareShellPath(std::wstring& path);

// Converts a prepared extended path to the drive/UNC display spelling Explorer
// parses for selecting the item.
HRESULT PrepareShellDisplayPath(std::wstring& path);

}  // namespace anywork

#endif  // RUNNER_LOCAL_PATH_H_
