# 开发版启动指南

## 标准启动（交互式终端）

在 PowerShell 或 cmd 里直接运行：

```bash
npm run tauri -- dev --config src-tauri/tauri.ocr-native.conf.json
```

- `tauri.ocr-native.conf.json` 是开发推荐配置：native ONNX OCR，不依赖 Python sidecar。
- 首次运行前需完成 README「开发环境」小节的 `npm install`、词典与 OCR 模型准备。

启动成功的判断依据（cargo 编译可能耗时数分钟，终端长时间无输出是正常的）：

- 出现主窗口「选词翻译工具」；
- Vite dev server 监听 `1420` 端口（`Get-NetTCPConnection -State Listen -LocalPort 1420`）；
- 进程列表里有 `translation-tool`（`Get-Process translation-tool`）。

## 非交互环境启动（进程管理器 / CI / 脚本 spawn）

**Windows 上 `npm` 不是可执行文件**，直接 spawn `npm` 会失败。原因：

`C:\Program Files\nodejs\` 下的 `npm` 是三个脚本，各自需要对应的解释器宿主：

| 文件 | 宿主 | 谁会用到 |
|---|---|---|
| `npm.ps1` | PowerShell | PowerShell 交互式输入 `npm` 时优先命中 |
| `npm.cmd` | cmd.exe | cmd 交互式；`spawn(..., { shell: true })` |
| `npm`（sh 脚本） | bash | Git Bash / WSL |

交互式 shell 之所以能裸敲 `npm`，是因为 shell 替你做了「按 PATH + PATHEXT 找脚本 → 选解释器执行」。而 `CreateProcess` / `child_process.spawn('npm')` 这类**直接进程创建没有 shell 参与**，只认 PE 可执行文件（.exe），于是报 `'npm' 不是内部或外部命令` 或 Node 里的 `ENOENT`。

正确做法（二选一）：

```text
# 方式一：显式给 cmd 宿主
C:\Windows\System32\cmd.exe /d /c "npm run tauri -- dev --config src-tauri/tauri.ocr-native.conf.json"

# 方式二：跳过脚本，直接调 node + npm-cli.js
"C:\Program Files\nodejs\node.exe" "C:\Program Files\nodejs\node_modules\npm\bin\npm-cli.js" run tauri -- dev --config src-tauri/tauri.ocr-native.conf.json
```

Node 脚本里等价写法是 `spawn('npm', args, { shell: true })`，或直接 spawn `npm.cmd` 的完整路径。

同样的规则适用于 `npx`、`yarn`、`pnpm`——它们在 Windows 上都是脚本，不是 exe。

## 常见失败症状对照

| 症状 | 根因 | 解法 |
|---|---|---|
| `'npm' 不是内部或外部命令` | 直接 spawn 了脚本名，无 shell 宿主 | 用上面「方式一/二」 |
| `spawn npm ENOENT`（Node） | 同上 | `shell: true` 或指 `npm.cmd` 完整路径 |
| `'"cmd.exe"' 不是内部或外部命令` | 上层工具把命令名带引号整体传下去（常见于 PTY 包装） | 关闭 PTY / 换直接 spawn 模式 |
| 启动后长时间无输出 | cargo 全量编译中 | 等待；用端口 1420 或 `translation-tool` 进程判断就绪 |

## macOS 启动

macOS 不需要 PowerShell。先安装 Xcode Command Line Tools（`xcode-select --install`）与 Rust stable，然后：

```bash
npm install
npm run build:dictionary     # 可选：生成 resources/dictionary.db
npm run ocr:models           # 下载并校验 PP-OCRv6 small
npm run ocr:ort              # 下载并校验 onnxruntime.dylib（Apple Silicon）
npm run tauri -- dev --config src-tauri/tauri.ocr-native.macos.conf.json
```

首次使用划词翻译时，macOS 会要求“辅助功能”权限；首次截图 OCR 需要“屏幕与系统音频录制”权限；ad-hoc 签名的构建不会被系统自动加入列表，需要在该设置页点“+”手动添加应用，授权后退出并重新启动应用。若截图预览全黑，通常是屏幕录制权限未生效，而不是模型或截图区域问题。

从终端运行 `tauri dev` 时，权限记在终端程序（Terminal / iTerm）名下：给终端授权一次即可，之后重启开发版无需再授权。

### 保持打包版权限（本机自签名证书）

macOS 把权限绑定到代码签名。ad-hoc 签名每次构建都会变，重新打包后权限就会失效。`scripts/package_macos.mjs` 会优先使用钥匙串里名为 `translation-tool Local Signing` 的代码签名证书（也可用环境变量 `MACOS_SIGNING_IDENTITY` 指定其它证书）；找不到时退回 ad-hoc。用这个证书签名后，只需授权一次，后续重新打包权限仍然有效。

创建证书（每台机器一次，最后一步会弹出系统密码框）：

```bash
cat > /tmp/sign.cfg <<'EOF'
[req]
distinguished_name=dn
x509_extensions=ext
prompt=no
[dn]
CN=translation-tool Local Signing
[ext]
basicConstraints=critical,CA:false
keyUsage=critical,digitalSignature
extendedKeyUsage=critical,codeSigning
EOF
openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -keyout /tmp/sign.key -out /tmp/sign.pem -config /tmp/sign.cfg
openssl pkcs12 -export -legacy -inkey /tmp/sign.key -in /tmp/sign.pem -out /tmp/sign.p12 -passout pass:tmp -name "translation-tool Local Signing"
security import /tmp/sign.p12 -k ~/Library/Keychains/login.keychain-db -P tmp -T /usr/bin/codesign
security add-trusted-cert -r trustRoot -p codeSign -k ~/Library/Keychains/login.keychain-db /tmp/sign.pem
rm -f /tmp/sign.key /tmp/sign.p12
security find-identity -v -p codesigning   # 应能看到该证书
```

从 ad-hoc 切换到该证书后，需要在“辅助功能”和“屏幕与系统音频录制”里删除旧的 translation-tool 条目并重新添加一次。

打包：

```bash
npm run tauri:build:ocr:mac
```

Tauri 自带的 DMG 打包会调用 Finder AppleScript，在无 GUI 自动化权限的终端里可能超时；因此该命令只构建 `.app`，再由 `scripts/package_macos.mjs` 用 `hdiutil`/`ditto` 生成 `.dmg` 与便携 `.zip`。
