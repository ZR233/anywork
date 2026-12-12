"""Verify the optional desktop Rclone payload before the release checkpoint."""
import argparse
import hashlib
import pathlib
import platform
import subprocess
import tempfile
import zipfile

VERSION = "v1.76.1"
# https://downloads.rclone.org/v1.76.1/SHA256SUMS
CHECKSUMS = {
    "linux-amd64": "76e009a1d5d9325eeec3f9e0f6140c48f7b06a8cc66cec4d8ce8f1024ffa6c31",
    "linux-arm64": "3eef4b7ed3f71f9d8c37ab63939caafb35f61441819bb91c53b4ce5c1181c698",
    "osx-amd64": "e87e6578a46f1f4fc6c47f06cc998b738c6ef4499ead8409f1a85fef63386213",
    "osx-arm64": "f8a11796fca19cf93e8f2ea9975c63ce976b48975af3f3ccf734441479eac292",
    "windows-amd64": "dd427474e0cdb8bf1461c742340c893f153ec7bede92e5c1c80659248ec1dfa8",
    "windows-arm64": "66b5f01604aa913284689a6b0c1111523c4d8317d47650232cf995a9fe50f805",
}


def stage(bundle, archive):
    system = {"Darwin": "osx"}.get(platform.system(), platform.system().lower())
    machine = platform.machine().lower()
    arch = {"x86_64": "amd64", "aarch64": "arm64"}.get(machine, machine)
    key = f"{system}-{arch}"
    if key not in CHECKSUMS:
        print(f"Network drives unavailable on {key}")
        return
    stem = f"rclone-{VERSION}-{key}"
    if not archive:
        url = f"https://downloads.rclone.org/{VERSION}/{stem}.zip"
        archive = subprocess.check_output(
            ["curl", "--fail", "--silent", "--show-error", "--location",
             "--retry", "2", "--max-time", "90", url],
            timeout=285,
        )
    if hashlib.sha256(archive).hexdigest() != CHECKSUMS[key]:
        raise ValueError("Rclone archive checksum mismatch")
    app = bundle / "anywork.app"
    resources = app / "Contents/Resources" if system == "osx" else bundle
    destination = resources / "data/rclone"
    destination.mkdir(parents=True, exist_ok=True)
    exe = "rclone.exe" if system == "windows" else "rclone"
    binary = destination / exe
    with tempfile.SpooledTemporaryFile() as stream:
        stream.write(archive)
        with zipfile.ZipFile(stream) as package:
            binary.write_bytes(package.read(f"{stem}/{exe}"))
            # The official README includes the complete copyright and MIT grant.
            (destination / "README.txt").write_bytes(package.read(f"{stem}/README.txt"))
    binary.chmod(0o755)
    if system == "osx":
        subprocess.run(["codesign", "--force", "--sign", "-", binary], check=True)
        subprocess.run(["codesign", "--force", "--sign", "-", "--preserve-metadata=entitlements,flags,runtime", app], check=True)
    version = subprocess.check_output([binary.resolve(), "version"], text=True, timeout=10)
    if version.splitlines()[0] != f"rclone {VERSION}":
        raise ValueError("Unexpected Rclone version")
    print(f"Verified {binary} ({VERSION})")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("bundle", type=pathlib.Path)
    parser.add_argument("--archive", type=pathlib.Path)
    args = parser.parse_args()
    stage(args.bundle, args.archive.read_bytes() if args.archive else None)
