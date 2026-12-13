# Windows NSIS 安装包构建说明

## 已验证的可复现命令（Git Bash / PowerShell 通用）

在 `C:\dev\WitCode\WitCode` 目录下，先确保 `witcode.exe` 没有正在运行（运行中的进程会持有 exe 文件句柄，导致 `link.exe` 报 `LNK1104`），然后设置代理并构建：

```bash
# Git Bash
cd /c/dev/WitCode/WitCode
powershell -NoProfile -Command "Get-Process witcode -ErrorAction SilentlyContinue | Stop-Process -Force"
source deploy/use-proxy.sh
npm run tauri build -- --bundles nsis
```

如果不使用辅助脚本，可直接显式指定代理（本机实测可用的是局域网代理）：

```bash
HTTPS_PROXY=http://192.168.20.90:7890 \
HTTP_PROXY=http://192.168.20.90:7890 \
ALL_PROXY=http://192.168.20.90:7890 \
npm run tauri build -- --bundles nsis
```

## 2026-12-13 实测结果

- 退出码：0
- 产物：`src-tauri/target/release/bundle/nsis/WitCode_0.1.0_x64-setup.exe`
- 大小：6,100,637 字节（约 5.82 MiB）
- SHA-256：`02CB9CD8CFF8935F8900D3AE4BD16CF1D456FB516F443A3F62F0C24E1451E2B4`
- 打包器从 GitHub 下载了 `nsis-3.13.zip` 和 `nsis_tauri_utils-v0.6.1.zip` 并校验哈希成功；缓存目录为 `%LOCALAPPDATA%\tauri`（本机为 `C:\Users\kybll\AppData\Local\tauri`）。

## 排错要点

- `failed to bundle project: timeout: global` 表示 Tauri 下载 NSIS 工具时网络超时。设置标准 `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` 后重试即可，不需要修改业务代码。
- 本机 `http://127.0.0.1:7890` 不可用；优先使用 `http://192.168.20.90:7890`。
- 如果失败信息是 `LINK : fatal error LNK1104: 无法打开文件 ... witcode.exe`，先结束正在运行的 `witcode.exe` 进程再构建。
- CI 环境 GitHub Actions 可直连 GitHub，无需代理；私有 Gitea runner 若也出网受限，请在 runner 环境变量中设置上述代理，而不是把代理写死在仓库中。
