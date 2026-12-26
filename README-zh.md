<p align="center">
  <img src="assets/logo/rex-ssh-wordmark.png" alt="rex-ssh" width="560">
</p>

<p align="center">
  <a href="README.md">English</a> | <a href="README-zh.md">中文</a>
</p>

[Rex](https://superlogical.com/rex/) 的 SSH 连接管理插件。它提供一个终端 UI 面板来管理 SSH 主机，并自动生成 OpenSSH 配置片段、使用系统钥匙串保存凭据，支持一键连接。

## 界面截图

| 浮层（Overlay） | 侧边栏（Sidecar） |
| --- | --- |
| ![浮层布局](assets/screenshots/overlay.png) | ![侧边栏布局](assets/screenshots/sidecar.png) |

## 功能

- 主机列表按分组分区，支持折叠/展开（点击分区标题或 `z`）、来源筛选和搜索；搜索范围覆盖别名、主机名、用户、分组名、标签和备注，支持鼠标和键盘操作
- 分组持久化在 `hosts.json` 中：删除或移走分组内最后一台主机后空分组仍然保留；分组标题悬浮显示重命名/删除图标，主机表单的分组下拉支持 `+ 新建分组…`
- 删除非空分组时可选择处理方式：把主机移入默认分组，或连同分组一起删除主机（同时清理托管 ssh_config 配置和钥匙串凭据）
- 托管主机保存在 `hosts.json`，并导出为被 `Include` 的 ssh_config 片段
- 导入 / 只读查看已有的 `~/.ssh/config` 主机（包括 `Include` 文件）；外部主机可隐藏或导入为托管主机
- 创建、编辑、复制和删除主机，并带有校验；可选分组、分号或逗号分隔的标签和备注
- 标签会在主机行内以 `#标签` 展示，支持搜索匹配并在详情中显示
- 已保存的密码 / 密钥口令以 `******` 占位展示，不暴露明文，未修改保存时保留原凭据；密钥保存在系统钥匙串（Linux Secret Service、macOS Keychain），配合 `rex-ssh askpass` 使用
- 测试连接使用表单中未保存的值，结果固定显示在表单底部，并且不会修改 `known_hosts`
- 支持 Sidecar（分栏）或 Overlay（浮层，默认高度/宽度比例 70%）布局，可用 `l` 或在设置中切换
- 中英双语界面（`en-US` / `zh-CN`）、确认/取消弹窗和响应式布局

## 运行要求

- 带本地端点的 Rex 服务（Linux/macOS 使用 Unix socket，Windows 使用命名管道或本机回环 TCP）
- OpenSSH（`ssh`；Windows 使用系统自带 `C:\Windows\System32\OpenSSH` 中的 OpenSSH Client）
- 保存密码需要系统凭据存储：Linux 使用 Secret Service，macOS 使用 Keychain，Windows 使用 Credential Manager。没有凭据存储时，仍可在终端提示中手动输入密码，或使用 `ssh-agent` / SSH 密钥。
- 仅在从源码构建时需要 Rust 工具链

## 安装

从源码目录安装：

```sh
./install.sh --from-source
```

从 GitHub 安装：

```sh
curl -fsSL https://github.com/hellolib/rex-ssh/releases/latest/download/install.sh | bash
```

安装脚本会把 Lua 插件复制到 `~/.config/rex/rex-ssh/`，安装 `~/.local/bin/rex-ssh`，运行 `rex-ssh init` 创建数据目录、托管 ssh_config 片段、在 `~/.ssh/config` 中添加托管 `Include`，并在 `~/.config/rex/init.lua` 中添加 `require("rex-ssh").setup{}` 配置块，然后重载 Rex。所有步骤都在用户级完成且可重复执行；修改过的配置会备份到 `~/.local/share/rex-ssh/backups/`（每个文件最多保留 5 份）。

macOS：安装方式和上面相同。release 提供 `rex-ssh-macos-aarch64` 和 `rex-ssh-macos-x86_64` 二进制，安装脚本会先校验 `SHA256SUMS`；`./install.sh --from-source` 只用于本地 Rust 工具链编译。如果 `rex` 不在 `PATH` 中，安装脚本和插件会改用 `Rex Server.app` 内置的 CLI。保存的凭据会存入登录 Keychain，服务名为 `rex-ssh`；首次读取时 macOS 可能会弹出钥匙串访问授权提示。

Windows：release 提供 `rex-ssh-windows-x86_64.exe` 和 `install.ps1`。运行 `powershell -ExecutionPolicy Bypass -File install.ps1`（下载校验后安装到 `%LOCALAPPDATA%\Programs\rex-ssh\rex-ssh.exe` 并执行 `rex-ssh.exe init`），或手动复制二进制后运行 `rex-ssh.exe init`。`init` 也会把内嵌的 Lua 插件写到 `%APPDATA%\rex\rex-ssh`。保存的凭据写入 Windows Credential Manager，服务名为 `rex-ssh`。

## 配置

默认快捷键在 Linux 上是 `ctrl+alt+s`，在 macOS 上是 `cmd+option+s`（切换面板）。可在 `~/.config/rex/init.lua` 中覆盖：

```lua
require("rex-ssh").setup{
  key = "cmd+option+s",            -- macOS 写法；Linux 使用 "ctrl+alt+s"
  panel_layout = "overlay",     -- 或 "sidecar"
  panel_ratio = 0.30,           -- sidecar 布局宽度比例
  overlay_ratio = 0.70,         -- overlay 悬浮窗大小比例（宽高）
  open_mode = "tab",            -- 或 "session"
  auto_import_external = false, -- 打开时自动导入未托管的 ~/.ssh/config 主机
  jump_on_open = true,          -- false：保持焦点在后台连接
  language = "auto",            -- "auto"、"zh-CN" 或 "en-US"
}
```

在面板中修改的设置会写入 `~/.local/share/rex-ssh/settings.json`，并覆盖 `setup{}`（优先级：默认值 < `setup{}` < `settings.json`）。

环境变量覆盖：`REX_CONFIG`、`XDG_CONFIG_HOME`、`XDG_DATA_HOME`、`REX_SSH_CODE_DIR`、`REX_SSH_DATA_DIR`、`REX_SSH_SSH_DIR`、`REX_SSH_SSH_CONFIG`、`REX_SSH_INIT_LUA`、`REX_SSH_BIN`、`REX_SSH_ASKPASS`、`REX_SSH_LANG`。

语言：`auto` 会根据 `REX_SSH_LANG` / `LC_ALL` / `LC_MESSAGES` / `LANG` 自动判断（`zh*` → `zh-CN`，其他 → `en-US`）；显式指定则会固定语言。

图标：面板只使用纯文本 Unicode 符号，不依赖 Nerd Font 或彩色 emoji 字体。顶栏按钮在宽屏显示图标+文字，窄屏折叠为图标；编辑、复制和删除会在文字标签前显示 `✎`、`⎘` 和 `×` 图标，分组标题悬浮时只显示图标操作。搜索结果的分组标题按匹配范围展示：结果包含多个分组时全部展示匹配的分组名（包括默认分组），只有默认分组结果时隐藏默认分组标题。弹窗按钮统一使用强调色，不使用警示色。图标不随操作系统切换，也没有 ASCII 回退模式。

## 使用

使用 `ctrl+alt+s`（Linux）/ `cmd+option+s`（macOS）或 `rex_ssh_open` 动作打开面板。顶部按钮包括：新建（`+`）、布局、设置、搜索和关闭按钮；宽屏显示图标+文字，窄屏折叠为图标。右下角的关于按钮使用简单的 `i` 符号，显示版本、仓库链接和使用帮助。

| 按键 | 操作 |
| --- | --- |
| `j` / `k` / 方向键 | 移动选中项 |
| `Enter` | 连接选中的主机 |
| `/` | 搜索别名、主机名、用户、分组名（含默认分组名）、标签和备注（`Enter` 保留筛选，`Esc` 清空） |
| `n` / `e` / `d` | 新建 / 编辑 / 删除托管主机 |
| `i` / `c` | 扫描 `~/.ssh/config` 主机 / 导入选中的外部主机 |
| `z` | 折叠 / 展开选中主机所在分组 |
| `x` | 循环来源筛选 |
| `s` / `l` / `?` | 设置 / 切换布局 / 帮助 |
| `Esc` | 清空搜索/筛选、关闭弹窗或面板 |
| `q` / `Ctrl-C` | 关闭面板 |
| 表单中的 `Ctrl-S` / `Ctrl-C` | 保存 / 取消 |

鼠标：单击选中，双击连接，点击行尾动作可编辑 / 复制 / 删除，悬浮分组标题显示重命名/删除图标，点击按钮和下拉框，滚动移动。删除含主机的分组时会弹出选择框，可选择移入默认分组或删除主机。主机表单的分组字段使用单选下拉框，支持 `+ 新建分组…`；新建分组即使为空也会保留。版本和仓库链接在「关于」中（右下角 `i` 按钮）；字段说明在设置中（`i`）。

### 打开方式

- `open_mode = "tab"`：在当前会话中打开新窗口/标签页
- `open_mode = "session"`：创建 `rex-ssh:<alias>` 会话并尝试切换过去

`jump_on_open = true`（默认）会聚焦新标签页/会话；设为 `false` 则保持当前焦点。切换会话需要在 Rex 中启用 Remote Control（Settings → General → Remote Control）；未启用时会话仍会创建，并显示如何切换的警告。

## 文件

- `~/.config/rex/rex-ssh/`：Lua 插件入口（`init.lua`、`bridge.lua`）
- `~/.local/share/rex-ssh/hosts.json`：托管主机元数据、持久化分组（包括空分组）和凭据状态
- `~/.local/share/rex-ssh/ssh_config`：生成的 OpenSSH 片段
- `~/.local/share/rex-ssh/settings.json`：UI 设置覆盖
- `~/.local/share/rex-ssh/backups/`：配置备份

插件只管理自己的片段和 `Include`，不会修改其他配置文件。如果 `Include` 缺失或不生效，面板会给出警告并禁用托管主机连接。

## 安全

- 密钥只保存在系统钥匙串中（Linux 的 Secret Service、macOS 的 Keychain），不会写入 JSON 或日志
- Askpass 只响应与目标主机/凭据匹配的提示；其他提示会交回 `/dev/tty`
- 测试连接使用 `StrictHostKeyChecking=yes` 和显式的 `UserKnownHostsFile`

## 开发

```sh
cargo check
cargo test
cargo build --release
```

如需在隔离环境做 Rex 集成测试，可把 `HOME`/`XDG_*` 指向临时目录并运行 `./install.sh --from-source`，然后使用临时配置执行 `rex server run --listen unix:///tmp/rex-ssh-test.sock`。

## 卸载

```sh
./uninstall.sh           # 保留数据和钥匙串凭据
./uninstall.sh --purge   # 同时删除数据、备份和钥匙串条目
```

## 许可证

MIT
