# R-SSH 全量本地审计

2026-12-02，基线 `8e592cf6`。审计开始时工作树保留了上一轮的 README、Unix 脚本和 Windows 验收入口改动。依据包括源码、仓内说明、现有验证日志、实跑的命令入口以及 R-Term 的只读依赖核对。

`cargo metadata --offline --locked --no-deps` 确认四个工作区成员 `rssh-cli`、`rssh-ssh`、`rssh-test-support`、`rssh-types`，默认成员是 CLI，所有路径依赖都在仓内。复查了目录中的 Cargo、Node、Python、Go、CMake 和 Xcode 工程入口、嵌套 Git 目录及 submodule。当前目录内的四个 crate 均已纳入审计。`scripts/ci/tests` 中是历史 Python 缓存，`target` 中是构建和验证产物。另有一份位于项目目录外的旧 detached 备份工作树。

## CLI 和终端

- **已验证。** 从源码离线安装调试版到临时根目录，运行 `rssh --help`、`rssh --version`。当前构建也实际运行直接 `USER@HOST`、委托 `rssh ssh`、SCP、SFTP 和转发入口。真实 OpenSSH 回环中，原生与委托 shell 都成功获得 PTY。1 MiB 管道校验 stdout、stderr 和退出码，交互 PTY 校验尺寸改变、Ctrl+C 字节转发及本地回显与行输入恢复。见 [README](../README.md)、[安装日志](../target/verification/full-audit-2026-12-02.w5TDec/install.log) 和 [当前二进制日志](../target/verification/full-audit-2026-12-02.w5TDec/real-openssh-current-debug.log)。
- **上一轮缺陷已复验。** 旧 Unix 检查在退出后立即比较 termios，macOS 的暂态 `PENDIN` 会产生误报。现有检查先实际输入一行，再核对回显、换行提交和完整属性。普通退出及 SIGTERM 两条路径均通过。早期调试构建另有一条加密 RSA 等待 `rsa-ok` 超时记录。本轮使用已有发布版复跑时，加密 RSA、ssh-agent 和恢复检查均通过。见 [早期终端失败](../target/verification/p2-openssh-2026-12-01.pNUhh6/loopback.log)、[调试版 RSA 超时](../target/verification/p2-openssh-2026-12-01.pNUhh6/loopback-debug.log) 和 [发布版复跑](../target/verification/full-audit-2026-12-02.w5TDec/real-openssh-prior-release.log)。
- **目标写法与远端 shell 范围。** 本机 `ssh -G -F /dev/null` 确认 `user@[::1]` 在系统 SSH 中仍保留方括号，`user@::1` 展开为 IPv6 地址。原生入口在连接前去掉方括号。对委托 SSH 可使用裸 IPv6 地址，保留 OpenSSH 自身的别名解析规则。便携验收脚本的 SSH 对端输入暂为 DNS/IPv4。远端命令按 POSIX argv 编码。若需要覆盖 IPv6 对端或 Windows 作为 SSH 服务端的默认 shell，可先加本机 IPv6 回环测试，再明确 Windows 远端命令的兼容范围。见 [原生目标解析](../crates/rssh-cli/src/main.rs)、[OpenSSH 委托](../crates/rssh-cli/src/openssh.rs) 和 [便携脚本](../scripts/ci/openssh_client.py)。
- **待 Windows 实机。** 现有 `.exe` 有上轮 Windows x64 GNU 交叉构建记录。本轮检查了 PowerShell 示例语法，Windows 控制台模式、`ssh.exe` 子进程、文件 ACL 和实机网络仍需现场证据。需要可操作的 Windows Terminal、Python 3、系统 OpenSSH Client、可达的 POSIX OpenSSH 测试端点、临时账号与登录密钥、经核验的主机公钥。服务端需要 SFTP 及本地和远程回环 TCP 转发。现场记录原生及委托 shell、SCP/SFTP、`-L/-R/-D`、未知及变更密钥提示、窗口前后尺寸、Ctrl+C、退出码和本地回显。运行方式见 [Windows 验收](windows-acceptance.md)，基线见 [交叉构建日志](../target/verification/p2-openssh-2026-12-01.pNUhh6/build-windows-x64.log)。

## 原生 SSH 库

- **已修复部分写入统计。** 合成 writer 接收 1 字节，随后远端关闭导致剩余写入被取消。旧实现记录为 0，修复后 `SshSessionOutcome.input_bytes` 为 1。回归 `shell_runner_remote_close_cancels_blocked_writer` 已通过。
- **已修复重复关闭。** 对输入发送 `Cancel`，合成 writer 返回关闭错误。旧实现调用 `close` 两次，修复后只调用一次并返回该错误。回归 `shell_runner_calls_close_once_on_explicit_cancel` 已通过。
- **已修复输出异常后的挂起。** 输出 sink panic 时，保持输入发送端打开。旧实现等到发送端被测试关闭才结束，修复后主动终止输入泵、关闭通道并返回 `SSH output pump panicked`。回归 `shell_runner_releases_open_input_after_output_panics` 已通过。这三项见 [会话泵源码](../crates/rssh-ssh/src/lib.rs)、[修复前](../target/verification/full-audit-2026-12-02.w5TDec/shell-before.log) 和 [定向复测](../target/verification/full-audit-2026-12-02.w5TDec/shell-after.log)。
- **生命周期接口说明已校正。** 阶段回调在报告阶段的上下文中同步执行，应保持非阻塞。自定义 reader 若需要让 split runner 取消阻塞输出，应覆盖 `read_output`，其默认实现继续支持旧 reader 排空关闭前输出。原生 reader、部分写入和错误优先级已有测试。见 [回调契约](../crates/rssh-ssh/src/russh_client.rs) 和 [reader 契约](../crates/rssh-ssh/src/lib.rs)。
- **已修复原生多算法主机密钥协商。** 同一回环 OpenSSH 端点提供 Ed25519 和 RSA/SHA-2，临时 `known_hosts` 仅固定 RSA。旧版原生连接选择 Ed25519 并返回 255，委托 OpenSSH 返回 0。新版原生连接优先协商客户端已启用且对应该端点 pin 的算法，明文和哈希 RSA pin 均返回 0。错误 RSA pin、撤销 RSA pin 以及同端口实际更换服务器 RSA 密钥均在用户认证前返回 255，报告实际公钥的 SHA-256 指纹，`known_hosts` 保持原字节。Windows 需在实机复测这一矩阵，Windows x64 GNU 发布版已交叉构建。[初次复现](../target/verification/full-audit-2026-12-02.w5TDec/host-key-multi-algorithm.log) · [修复前](../target/verification/host-key-negotiation-2026-12-02.qr36xa/before.log) · [macOS 发布版](../target/verification/host-key-negotiation-2026-12-02.qr36xa/macos-release.log) · [同端口换钥](../target/verification/host-key-negotiation-2026-12-02.qr36xa/server-key-rotation.log) · [Windows 交叉构建](../target/verification/host-key-negotiation-2026-12-02.qr36xa/windows-x64-build.log) · [Windows 实机验收](windows-acceptance.md#ed25519-and-rsa-on-the-same-server)
- **主机证书和认证范围。** 原生 handler 对主机证书返回拒绝，`@cert-authority` 由系统 OpenSSH 路径消费。普通 key 的未知、变更、撤销、哈希名单、多 pin、并发首次写入，以及“拒绝发生在密码提示前”已有测试或真实回环证据。原生认证的密码、加密密钥和 agent 都有测试。若要在库内支持主机证书，可先用临时 CA、有效及失效证书、主体不匹配和撤销夹具确定边界。Windows OpenSSH Agent/Pageant 的实机行为仍需对应客户端服务。见 [主机身份和 agent 实现](../crates/rssh-ssh/src/russh_client.rs) 及 [本地连接矩阵](../crates/rssh-ssh/tests/loopback_native.rs)。
- **活动会话的取消仍受输入队列约束。** `SshInputEvent::Cancel` 与数据共用输入队列。写入因流控停住且读端无进展时，排队的 `Cancel` 不能及时唤醒当前写入。`with_connection_cancellation` 在阻塞 shell opener 中参与仲裁，生命周期转发使用 `RusshForwardCancellation`。现有单测覆盖对端关闭时取消阻塞 writer。可先加一条本地合成用例覆盖读写同时停滞，再决定是否提供带外取消。旧 `run_shell_with_io` 是顺序兼容 API，新调用可使用事件式接口。见 [会话泵](../crates/rssh-ssh/src/lib.rs) 和 [取消实现](../crates/rssh-ssh/src/russh_client.rs)。
- **交互口令的超时策略待定。** 单独的 async helper 和 direct-tcpip 有各自的 deadline，CLI 同步读取密码或密钥口令，Tokio deadline 无法中断正在执行的阻塞读取。现有回环覆盖网络握手超时和正常静默。可先用合成 provider 复测待输入与已输入两个阶段，再决定网络超时和现场输入等待应如何分别取消。见 [deadline 实现](../crates/rssh-ssh/src/russh_client.rs) 和 [CLI 口令回调](../crates/rssh-cli/src/main.rs)。
- **转发容量待定义。** 原生远程转发为各监听创建默认 Tokio 多线程 runtime，收到转发通道时为连接单独启动任务。目前覆盖单条转发的数据和生命周期，容量上限尚未度量。可先用少量回环并发记录 worker 数和连接释放，再据实际使用场景确定是否复用有界 runtime 和设置并发上限。见 `open_remote_tcpip_forward_with_lifecycle` 及 `server_channel_open_forwarded_tcpip`。[转发实现](../crates/rssh-ssh/src/russh_client.rs)

## SCP、SFTP、转发与测试支持

- **已验证正常路径。** 真实本机 OpenSSH 上 SCP/SFTP 逐字节读回，覆盖带空格的路径和 SFTP 标准输入批处理。CLI 用数据往返验证 `-L/-R/-D`，库集成测试验证原生 direct-tcpip 和带自动端口分配的 remote forwarding。旧 SCP `-O`、SFTP 测试根目录和进程关闭属于 Rust 夹具验证范围。见 [CLI 互通测试](../crates/rssh-cli/tests/openssh.rs)、[库的回环测试](../crates/rssh-ssh/tests/loopback_native.rs) 和 [工作区测试日志](../target/verification/full-audit-2026-12-02.w5TDec/workspace.log)。
- **已修复夹具覆盖既有文件。** 用已有 `authorized_keys` 和 `known_hosts` 的一次性目录运行 `openssh-sshd.sh`，旧脚本覆盖两文件。现在会在生成密钥前拒绝，状态码为 73，内容保持完整。单次目录由原子的 `mkdir` 取得，启用转发时 shell 启动和 history 使用该新建的私有目录。冲突回归与真实回环均通过。见 [覆盖复现](../target/verification/full-audit-2026-12-02.w5TDec/fixture-before.log)、[启动脚本](../scripts/ci/openssh-sshd.sh) 和 `isolated_openssh_sshd_launcher_preserves_preexisting_state`。
- **已修复清理失败吞掉原始传输错误。** 注入 SCP 上传及远端清理同时失败，旧的独立入口只打印清理错误。现在清理失败另带临时目录路径输出，同时保留原始上传错误。上传单独失败、清理单独失败、两者失败及全部成功四种场景均已复测。见 [修复前](../target/verification/full-audit-2026-12-02.w5TDec/transfer-diagnostic-before.log)、[四种组合复测](../target/verification/full-audit-2026-12-02.w5TDec/transfer-diagnostic-after.log) 和 [传输验收实现](../scripts/ci/openssh_client.py)。
- **待 Windows 失败路径复测。** Rust `ChildGuard` 对其拥有的进程调用 `Child::kill`。Windows CLI 以子进程执行 OpenSSH，Rust 夹具的超时回收需要在 Windows 上观察整个进程树和端口。便携 Windows 入口已经使用 `taskkill /T`。本地已有合成 reaper 和端口释放测试，接下来可先为 Windows 超时用例准备 PID 和端口断言。见 [进程监护](../crates/rssh-test-support/src/process.rs)、[Windows 委托执行](../crates/rssh-cli/src/openssh.rs) 及 [便携脚本](../scripts/ci/openssh_client.py)。

## 类型、跨仓与交付

- **`rssh-types`。** 原语只包含 `u16` 终端行列与面积计算。用户入口过滤零尺寸，`SshSessionConfig::try_new` 对零尺寸报错。该 crate 单独编译，使用它的配置、PTY resize 和 CLI 路径已通过测试。见 [类型定义](../crates/rssh-types/src/lib.rs) 和 [配置入口](../crates/rssh-ssh/src/lib.rs)。
- **已校正 R-Term 合同。** R-SSH 的拆分说明把 9 月曾使用的固定 Git 依赖写成了现状。只读核对 R-Term HEAD `f3e0e757` 的 `README.md`、`docs/formal-split.md`、`crates/rterm-ssh/Cargo.toml` 和 `Cargo.lock`。当前 R-Term 拥有自己的 SSH 后端，依赖 upstream `russh`，两仓可以独立构建。R-SSH 的说明已保留拆分历史并反映现状。见 [R-SSH 拆分记录](formal-split.md)。
- **依赖审计的时效。** `cargo audit --no-fetch --no-yanked --stale` 本地库 `d9cb059f`（2026-11-09）未报命中。已有更晚的离线审计证据记录 0 个漏洞和 `chrono` 的 `RUSTSEC-2026-0543` unmaintained 提示。`cargo tree -p rssh-cli -e normal -i chrono` 的生产依赖图为空。完整工作区的链路为 `rssh-test-support → russh-sftp → chrono`。如需当前漏洞或 yanked 数据，应在获准联网后更新数据库。可本地先继续核对上游测试依赖的替换范围。见 [本轮离线审计](../target/verification/full-audit-2026-12-02.w5TDec/dependencies.log) 和 [旧审计 JSON](../target/verification/cargo-audit.json)。
- **Cargo 注册表交付待决定。** 文档中的 `cargo install --path` 使用当前源码并已通过离线安装验证。单独运行 `cargo package --offline --locked --allow-dirty --no-verify -p rssh-cli` 退出 101，首个阻塞是 `rssh-ssh` 路径依赖没有版本约束。若要分发注册表包，需要决定各 crate 的独立发布范围，再处理版本、顺序和授权。可先在本机确定产物清单及次序。见 [CLI manifest](../crates/rssh-cli/Cargo.toml) 和 [打包日志](../target/verification/full-audit-2026-12-02.w5TDec/package.log)。
- **CI、Linux 与历史认证。** 工作流中的 Linux/macOS 路径运行真实 OpenSSH 发布版脚本。Windows job 运行 Rust 测试和常规构建，真实 POSIX OpenSSH 对接及控制台验收需要对应 Windows 环境。默认分支 CI 的核对结果见下方复审。本机现有 Debian 13 ARM64 的 213 项通过记录早于本轮源码修改。正式拆分中 Windows `H:` 收据、Stage 7 认证和试验记录 `certified:false` 属于独立发布或历史门槛，后续需原收据、受控 runner 或产品发布决定。[工作流](../.github/workflows/windows.yml) · [Debian 历史日志](../target/verification/validation.log) · [试验来源](../TRIAL-SOURCE.json)

## 默认分支 CI 复审

托管运行 `44353566569` 第 1 次执行的 `main` 提交与本机 HEAD 均为 `8e592cf6a714d59599ec692f1feccf98fa59e28b`。该运行的 Ubuntu 通过，macOS 和 Windows 失败。本机验证使用该 HEAD 上的工作树候选。[运行详情](https://github.com/a1112/R-SSH/actions/runs/44353566569) · [Ubuntu job](https://github.com/a1112/R-SSH/actions/runs/44353566569/job/134975511826)

- **macOS 第 8 步。** 真实 OpenSSH 发布版的 `check_terminal(..., terminate=True)` 在收到 SIGTERM 后立即比较 termios，报 `local terminal modes were not restored`。同一步在进入该分支前已完成常规退出检查。本次本机原断言的 SIGTERM 路径回放四次均通过，独立 PTY 探针稳定复现了 canonical 模式刚恢复时的内核暂态 `PENDIN`，首次本地输入后全量属性相等。候选沿用上一轮在 `check_restored_terminal` 中验证本地回显和换行后比较全量属性的修复，并新增默认交互 shell `exit 0`、本地有 TTY 时 `-T` 保持属性、标准流重定向时的自动 shell 和二进制管道。强制 PTY 的 resize、Ctrl+C、常规退出 23 和 SIGTERM 路径均通过。夹具对子进程先发 SIGTERM，超时后强制回收，忽略 SIGTERM 的合成子进程已验证可回收。[macOS job](https://github.com/a1112/R-SSH/actions/runs/44353566569/job/134975510649#step:8) · [终端用例](../scripts/ci/openssh-cli.py) · [管道用例](../scripts/ci/openssh_client.py) · [本机真实 OpenSSH](../target/verification/ci-terminal-2026-12-02.1T5fJa/macos-regression-final.log) · [PENDIN 与清理](../target/verification/ci-terminal-2026-12-02.1T5fJa/macos-pendin-and-cleanup.log) · [原断言本机回放](../target/verification/ci-terminal-2026-12-02.1T5fJa/macos-legacy-sigterm.log)
- **Windows 第 5 步。** `rssh-test-support` 的 `process::tests::nonblocking_poll_observes_child_completion_and_output` 在 `poll completion deadline` 断言失败，另 76 项通过。旧用例在启动 PowerShell 后用两秒轮询预算观察退出。候选用同一测试二进制启动受临时文件控制的子进程，依次验证运行中、释放后退出及捕获输出，然后确认 `ChildGuard` 已释放进程。macOS 串行运行 21 项进程测试全过，覆盖正常退出、超时、显式终止和后台回收。[Windows job](https://github.com/a1112/R-SSH/actions/runs/44353566569/job/134975511201#step:5) · [进程用例](../crates/rssh-test-support/src/process.rs) · [本机进程回归](../target/verification/ci-terminal-2026-12-02.1T5fJa/process-regression.log)
- **待 Windows 原生运行。** Windows x64 GNU 测试目标交叉检查通过。Windows checkout 需用项目固定的 Rust 1.89.0 跑进程定向用例，流水线等效验证使用原步骤 `cargo test --locked --workspace --all-targets -j 2` 与 `RUST_TEST_THREADS=4`。控制台验收需要 Windows Terminal、Windows OpenSSH Client、Python 3 和可达的隔离 OpenSSH 对端，以记录有终端退出 0 与无终端管道的效果。[Windows 交叉检查](../target/verification/ci-terminal-2026-12-02.1T5fJa/windows-test-cross-check.log) · [Windows 验收步骤](windows-acceptance.md)

## 本轮验证记录

| 检查 | 结果与证据 |
| --- | --- |
| macOS ARM64 Rust 工作区，Rust 1.89.0、2 个测试线程 | 215 项通过，0 失败、0 忽略。[日志](../target/verification/full-audit-2026-12-02.w5TDec/workspace.log) |
| 合成通道定向回归 | 修复前 3 项失败，修复后筛选的 13 项全部通过。[前](../target/verification/full-audit-2026-12-02.w5TDec/shell-before.log) · [后](../target/verification/full-audit-2026-12-02.w5TDec/shell-after.log) |
| 当前调试版和修订后的脚本 | 真实 OpenSSH shell、传输、转发、信任和 PTY 全部通过。[日志](../target/verification/full-audit-2026-12-02.w5TDec/real-openssh-current-debug.log) |
| 已有 macOS 发布版和修订后的脚本 | 真实 OpenSSH 全流程及 RSA/agent/终端扩展检查通过。[日志](../target/verification/full-audit-2026-12-02.w5TDec/real-openssh-prior-release.log) |
| 代码和脚本检查 | 严格 Clippy、rustfmt、`git diff --check`、Bash/Python 语法及 PowerShell 示例解析通过。[Clippy](../target/verification/full-audit-2026-12-02.w5TDec/clippy.log) |

本轮的复现用临时账号对应的回环服务、临时密钥及临时目录。所有新增源码和说明均在 R-SSH 当前工作区，远端设置和 R-Term 保持原样。
