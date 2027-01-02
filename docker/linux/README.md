# Linux 构建环境

本目录提供项目级 Ubuntu 22.04 / amd64 构建环境。本地开发、其他 CI 系统和
GitHub Actions 使用同一个 Dockerfile；镜像不是应用运行镜像，也不包含项目成品、
用户配置或凭据。

## 本地构建与使用

以下命令从仓库根目录执行，需要 Docker 与 BuildKit：

```sh
docker build -f docker/linux/Dockerfile --target linux-build -t anywork-linux-build:local .
bash docker/linux/scripts/run.sh anywork-linux-build:local cargo test --locked -p pl-xtask
bash docker/linux/scripts/run.sh anywork-linux-build:local cargo xtask build-gui
```

仅验证 Rust 环境时，可构建 `--target rust-env`。完整镜像额外提供 Flutter、
Zig/cargo-zigbuild、FRB 生成器、cargo-expand、GTK/C++ 原生构建和 Debian 打包工具。
生成器使用固定版本及已校验摘要的预编译文件，在镜像中准备，CI 不再逐作业安装。
容器内仍使用仓库正式入口；
不要绕过 xtask 直接构建 Flutter Linux 工程。

Linux 前端 CI 也使用同次解析并校验的完整镜像，直接运行官方 Flutter/Dart 检查与
无显示的 widget 测试，不因此运行 Rust/FRB 或桌面测试。这些测试也会构建原生资源：
`cnativeapi` 需要 GTK 3、X11、Xi，`flutter_recorder` 链接 `-lasound` 需要 ALSA 开发包
`libasound2-dev`，只有运行库 `libasound2` 不够。开发依赖与 C++ 工具统一预装在镜像中，
消费者作业不执行 `apt-get` 补装。镜像 smoke 编译并运行 C++ 程序，验证上述依赖；
检查 ALSA 时只读取库版本，不需要音频设备。

运行脚本挂载当前 checkout，并保留其绝对路径和工作目录，便于预构建工具的工作区
身份核验。它不挂载真实 HOME、Docker socket 或个人凭据，也不需要 GitHub 环境变量。
工程产物仍写到仓库既有 `target/`、`dist/` 等位置；按运行脚本的用户映射处理宿主
写权限，不用特权容器解决目录权限问题。不要将镜像发布 token 传给项目构建。
显式设置 `CARGO_HOME` 时，运行脚本会创建并挂载该专用缓存目录，保持宿主与容器路径一致。
该目录只用于构建缓存，不应包含个人凭据。CI 将其放在 runner 临时目录，位于 checkout
之外：`rust-cache` 按路径识别外部依赖，放在 checkout 内会在保存时被误当作工作区源码清理。
Cargo 1.100 的中间产物仍保存在默认 `target/`，但其内部布局已经改变；CI 使用支持新布局的
`rust-cache`，由工作区检查作业保存共享依赖缓存，其他 Linux 作业恢复同一缓存。xtask 使用的
`target/xtask` 和两个远端辅助进程交叉目标分别缓存；同次运行中需要精确复用的
可执行文件仍通过经校验的构件传递。
RC 和发布的辅助进程构建恢复相同环境、工具链及依赖的缓存，不修改已保存的缓存。
Linux 发布构建也恢复工作区与 xtask 的依赖缓存；`anywk` 的 x86_64 musl 发布依赖使用
独立缓存，由默认分支上的发布构建保存，避免与辅助进程不同的编译参数造成缓存失配。
CLI 使用镜像已有的 Zig/cargo-zigbuild 静态构建，并在打包与解包时校验没有动态加载器或共享库导入。
缓存按工具链、环境、依赖和平台区分；并行作业不会等待同一次运行的缓存写入。
宿主须支持 Linux amd64 容器、可读写的 checkout 挂载、`/proc` 与子进程 subreaper；
建议以普通开发用户运行脚本，容器使用相同 UID/GID，避免留下 root 所有的产物。
镜像包含固定版本的 Git 与系统 OpenSSH 客户端，并验证 NUL 分隔的工作树清单及 SSH
配置解析。宿主 UID 在镜像中没有账户记录时，使用 `nss_wrapper` 的容器内临时账户
映射满足 OpenSSH 的身份查询，不修改 `/etc/passwd`、宿主账户或实际 UID/GID。

已准备好辅助进程成品时，可以复用它们而不重新编译：

```sh
export PURE_REMOTE_HELPER_PREBUILT_DIR="$PWD/dist/remote-helper"
bash docker/linux/scripts/run.sh anywork-linux-build:local cargo xtask build-gui
```

该目录必须包含两个 musl 架构的可执行文件、SHA-256 和协议元数据。预构建资源缺失或
校验失败直接报错，不回退源码编译。未设置这个变量的普通本地构建仍沿用 xtask 的
辅助进程构建行为。

## 工具链与环境身份

Rust 唯一配置源是根目录 `rust-toolchain.toml`。Dockerfile 原样复制该文件，由
rustup 安装其 channel、profile、components 和 targets，不另设 `RUST_VERSION`。
运行时禁止自动安装其他 Rust 工具链；源码工具链与镜像不匹配时，应制作对应环境，
不能临时安装后继续使用错误镜像。

非 Rust 工具的固定版本和下载摘要位于 `versions.env`，生成器独立位于 `codegen.env`，
以便升级生成器时复用其他镜像层。基础镜像固定 digest。
当前 Flutter 基线为 stable 3.50.4，随附 Dart 3.14.4。Windows/macOS CI 与发布构建
使用同一 Flutter 版本。升级时同步应用的 SDK 约束与 Pub 锁文件，并从 Flutter 官方
release metadata 核对 Linux SDK 的 SHA-256。
Flutter、交叉编译工具、生成器与 Rust 使用独立制作阶段，升级 Rust 时可复用其余工具层。
Flutter SDK 自用的工具依赖及其原生配置随镜像交付，供非 root 用户读取；这不包含本项目的
pub 依赖缓存，也不引用镜像制作者的 `/root` 私有目录。
固定 Git 的对应源码归档、许可证及构建输入保留在镜像内
`/opt/anywork-image/git-source/`，不包含本项目源码或编译成品。

```sh
python3 docker/linux/scripts/image-key.py
```

环境身份覆盖工具链文件、Dockerfile、忽略规则、版本输入与必要脚本，排除业务源码、
`Cargo.lock` 和本说明。业务代码变化不需要制作新环境；工具链组件或 target 变化也会
改变环境身份。系统环境升级应修改相应固定输入，而不是覆盖既有环境标签。

发布镜像位于 `ghcr.io/zr233/anywork-linux-build`。输入标签 `inputs-<hash>` 用于发现
匹配环境，实际执行应使用解析后的 `@sha256:...` 引用，不依赖 `latest`。开发者也可
完全不使用 registry，直接从对应源码本地构建。

已发布的匹配环境可匿名解析为固定 digest 后拉取并运行：

```sh
set -e
repository='ghcr.io/zr233/anywork-linux-build'
key="$(python3 docker/linux/scripts/image-key.py)"
digest="$(docker buildx imagetools inspect "$repository:inputs-$key" --format '{{json .Manifest}}' |
  python3 -c 'import json,sys; print(json.load(sys.stdin)["digest"])')"
image="$repository@$digest"
docker pull "$image"
test "$(docker image inspect "$image" --format '{{index .Config.Labels "io.anywork.build-inputs"}}')" \
  = "$key"
bash docker/linux/scripts/run.sh "$image" cargo test --locked -p pl-xtask
```

此处需要 Docker 自带的 Buildx CLI，仅查询 registry，不创建 builder。环境尚未发布时
解析会失败，应本地构建相同输入或等待环境发布，不跳过身份检查或继续使用旧环境。

## 镜像制作与 CI

GitHub 的触发、权限、registry 登录和 artifact 交接属于 `.github/workflows/`
的适配层，不是本目录脚本的运行前提。镜像制作监听 `rust-toolchain.toml` 与实际环境
输入：PR 验证自身候选但不发布，`main` 的环境输入变化或显式手动运行通过验证后发布，
不覆盖相同输入标签。普通功能分支 push 不额外启动镜像发布，避免与 PR 候选构建重复。
普通消费者直接拉取匹配的 digest；仅未发布的 PR 环境通过当次运行的构件传递候选。
应用发布与 RC 只消费已发布环境。新输入的镜像可能仍在构建，只有 registry 明确报告该标签不存在时，
才每隔 30 秒查询同一标签，最多重试 60 次。仍缺失时，检查对应的 Linux Build Image 是否成功，
再重跑原发布流程中失败的环境解析作业。鉴权、限流、网络错误和无效摘要直接报错，不改用其他镜像。
GitHub 消费者下载固定 digest 失败时最多尝试三次，重试间隔为 2 秒和 4 秒；
每次使用同一引用并保留 Docker 原始错误，连续失败返回最后一次退出码。
下载成功后仍须核对构建输入标签，身份不匹配直接失败，不重试或改用其他环境。

镜像检查包含离线 Rust 编译、声明组件和 targets、GTK/C++ 最小编译及 Linux 进程
监督所需能力。这些只证明构建环境可用，不代表应用成品已经通过兼容或业务验收。

## DEB 与兼容范围

```sh
bash docker/linux/scripts/run.sh anywork-linux-build:local \
  cargo xtask release-gui stage --version <x.y.z> --bundle "$PWD/dist/anywork-release"
bash docker/linux/scripts/run.sh anywork-linux-build:local \
  cargo xtask release-gui verify --version <x.y.z>
```

版本必须与源码一致；stage 只消费显式预构建 bundle，不编译 GUI 或 helper，拒绝
覆盖已有发布目录。输出在 `dist/studio-release/<x.y.z>/`：Debian 包及其
`.deb.sha256`，最终发布汇合时另生成 Minisign 签名和多平台清单。首次安装使用系统包管理器，例如 `sudo apt install ./anywork-<version>-linux-x86_64.deb`。

首版成品验证目标为 Ubuntu 22.04、24.04 与 Debian 12、13 的 amd64。构建环境固定
Ubuntu 22.04，完整 ELF 的 GLIBC 需求不高于 2.35，其他 ABI 需求也须满足最低环境。
辅助进程与 `anywk` CLI 使用 musl，不表示 Flutter、GTK 和 Rust bridge 不再依赖 glibc。

兼容检查在干净运行环境安装同一 DEB，不能借用本镜像预装的开发库掩盖漏依赖。
不承诺更旧发行版或全部桌面业务；支持与证据边界见
[发布契约](../../design/23-release-update.md)。

Windows / Linux 共用后台更新检查与签名验证；Linux 安装阶段通过 PackageKit 与 Polkit 系统授权，普通退出不安装。`build-gui` 将独立更新辅助程序和固定 action 一并放入 bundle，`stage` 只消费这些预构建输入。
