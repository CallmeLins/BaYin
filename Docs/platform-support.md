# 跨平台支持与验收

BaYin 的原生播放队列、进度和曲终切换由 Rust 音频线程管理。界面、托盘、锁屏和媒体键发送相同的播放命令。浏览器使用独立的 HTMLAudio 适配器，只播放浏览器可访问的 HTTP(S) 音源，不调用 Tauri IPC。

| 平台 | CI 检查 | 当前发版工作流 | 平台差异 |
| --- | --- | --- | --- |
| Windows x64 | Rust 工作区测试、前端构建与播放契约 | 安装包 | 系统媒体、任务栏控制；Haze 取决于系统支持 |
| Windows ARM64 | 交叉编译检查 | 暂无安装包 | 编译检查不代替实际验证系统媒体和玻璃效果 |
| macOS ARM64 / x64 | 两种架构编译检查 | Universal 安装包 | 系统媒体与原生材质 |
| Linux x64 | 编译检查 | 暂无安装包 | MPRIS 依赖桌面 D-Bus 会话；不提供 Haze |
| Android ARM64 / ARMv7 / x64 | 三种 ABI 编译检查 | 三种 ABI 的 APK | 目录扫描需要存储权限；文件导入可通过系统选择器；媒体通知依赖系统权限 |
| iOS ARM64 | 编译检查 | 暂无自动打包 | 支持通过系统选择器导入文件；不提供目录扫描，暂未接入系统 Now Playing |

这里的 CI 检查描述的是工作流配置，不表示所有目标均已跑通。`cargo check` 不验证最终链接、安装或设备上的音频输出。

## 本地回归

在主仓根目录运行：

```sh
cargo test --locked --manifest-path src-tauri/Cargo.toml --workspace
npm --prefix src-ui run test:playback-contract
npm --prefix src-ui run build
```

CI 使用主仓的默认令牌检出 BaYin，再用 `PAT_TOKEN` 检出 `src-ui` 所指向的 BaYinUI 提交。令牌只需能读取 BaYinUI 的 **Contents**；Actions/Metadata 的读权限不能代替 Contents。涉及前端改动时先推送 BaYinUI 提交，再推送更新子仓指针的主仓提交。来自外部 fork 的 PR 只运行不依赖私有子仓的播放核心测试。

## 实机冒烟

1. 选三首曲目，分别验证顺序、单曲循环和随机模式。播放至曲终，确认曲目、队列高亮、进度和系统媒体信息同步。
2. 从托盘、任务栏或锁屏切歌／暂停，后台等待后回到应用，确认队列没有被旧界面状态覆盖。
3. 播到中段后退出再打开，确认不会自动播放；点播放后从保存位置继续。暂时断开音源，恢复后重试，检查进度不会被失败的打开操作清零。
4. 播放和暂停时分别切换扬声器、蓝牙耳机。恢复播放后检查进度、音量和 EQ，确认不会意外播放或跳到下一首。
5. Android 分别测试允许／拒绝目录扫描权限，以及从系统选择器导入音频；iOS 验证 Files 导入。重启后应仍可播放，重新扫描不应删除已导入的曲目。
