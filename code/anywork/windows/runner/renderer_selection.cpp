#include "renderer_selection.h"

#include <dxgi1_2.h>
#include <wrl/client.h>

namespace anywork {
namespace {

constexpr bool IsAffectedAdapter(const DXGI_ADAPTER_DESC1& adapter) {
  // NVIDIA GeForce GT 730 variants. See flutter/flutter#197444 and
  // NVIDIA's supported GPU lists for the 390 and 470 driver branches.
  return adapter.VendorId == 0x10DE &&
         (adapter.DeviceId == 0x0F02 || adapter.DeviceId == 0x0FC9 ||
          adapter.DeviceId == 0x1287);
}

}  // namespace

bool ShouldUseSkia() {
  Microsoft::WRL::ComPtr<IDXGIFactory1> factory;
  if (FAILED(::CreateDXGIFactory1(IID_PPV_ARGS(factory.GetAddressOf())))) {
    return true;
  }

  // Windows and ANGLE can select a non-primary GPU on hybrid systems.
  // Check every hardware adapter because the engine hasn't started yet.
  bool found_hardware = false;
  for (UINT index = 0;; ++index) {
    Microsoft::WRL::ComPtr<IDXGIAdapter1> adapter;
    const HRESULT result = factory->EnumAdapters1(index, adapter.GetAddressOf());
    if (result == DXGI_ERROR_NOT_FOUND) {
      return !found_hardware;
    }
    if (FAILED(result)) {
      return true;
    }

    DXGI_ADAPTER_DESC1 description{};
    if (FAILED(adapter->GetDesc1(&description))) {
      return true;
    }
    if (description.Flags &
        (DXGI_ADAPTER_FLAG_SOFTWARE | DXGI_ADAPTER_FLAG_REMOTE)) {
      continue;
    }
    if (IsAffectedAdapter(description)) {
      return true;
    }
    found_hardware = true;
  }
}

}  // namespace anywork
