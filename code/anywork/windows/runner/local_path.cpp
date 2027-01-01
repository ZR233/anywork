#include "local_path.h"

#include <pathcch.h>
#include <shlwapi.h>

#include <algorithm>
#include <string>

namespace anywork {

HRESULT PrepareShellPath(std::wstring& path) {
  std::replace(path.begin(), path.end(), L'/', L'\\');
  if (::PathIsRelativeW(path.c_str())) return E_INVALIDARG;
  // Dart can read an ordinary long path even when the runner's Win32 file
  // APIs require extended drive/UNC syntax. Do not depend on 8.3 aliases.
  if (path.size() >= MAX_PATH && path.compare(0, 4, L"\\\\?\\") != 0) {
    if (path.compare(0, 4, L"\\\\.\\") == 0 ||
        (path.compare(0, 2, L"\\\\") != 0 && path.compare(1, 2, L":\\") != 0)) {
      return E_INVALIDARG;
    }
    PWSTR extended = nullptr;
    const HRESULT status = ::PathAllocCanonicalize(
        path.c_str(), PATHCCH_ENSURE_IS_EXTENDED_LENGTH_PATH, &extended);
    if (FAILED(status)) return status;
    path.assign(extended);
    ::LocalFree(extended);
  }
  // Shell normalization must not redirect a trailing dot/space to another file.
  if (path.compare(0, 4, L"\\\\?\\") == 0 &&
      (path.back() == L'.' || path.back() == L' ' ||
       path.find(L".\\") != std::wstring::npos ||
       path.find(L" \\") != std::wstring::npos)) {
    return E_INVALIDARG;
  }
  const DWORD attributes = ::GetFileAttributesW(path.c_str());
  if (attributes == INVALID_FILE_ATTRIBUTES) {
    return HRESULT_FROM_WIN32(::GetLastError());
  }
  return (attributes & FILE_ATTRIBUTE_DIRECTORY)
             ? HRESULT_FROM_WIN32(ERROR_DIRECTORY)
             : S_OK;
}

HRESULT PrepareShellDisplayPath(std::wstring& path) {
  // Only Explorer's parser needs a drive or UNC display name.
  return ::PathCchStripPrefix(path.data(), path.size() + 1);
}

}  // namespace anywork
