# Skyward Recovery for Meizu 20 INFINITY (`m2392`)

[![License: GPL v3+](https://img.shields.io/badge/License-GPLv3%2B-blue.svg)](LICENSE)
[![Device: Meizu 20 INFINITY (m2392)](https://img.shields.io/badge/Device-Meizu%2020%20INFINITY%20(m2392)-purple.svg)](#适配亮点与双内核实测)
[![Upstream: kirklin/skyward 0.5.1](https://img.shields.io/badge/Upstream-kirklin%2Fskyward%200.5.1-green.svg)](https://github.com/kirklin/skyward)

基于上游 [kirklin/skyward](https://github.com/kirklin/skyward)（Rust 编写的现代 Android Recovery，`0.5.1`）为 **魅族 20 INFINITY（`m2392` / `meizu20Inf`，第二代骁龙 8）** 深度适配的专属 Recovery 分支。

- **维护与构建署名**：`令和为一 lhf1a@github`（关于本机署名：`© 2026 Kirk Lin · 令和为一 lhf1a@github`）
- **开源协议**：[GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)
- **上游文档**：[UPSTREAM_README.md](UPSTREAM_README.md) · [UPSTREAM_README.zh-CN.md](UPSTREAM_README.zh-CN.md)

---

## 界面预览（魅族 20 INFINITY 真机原生 `1368×3192` 截图）

| 主页 | 安装 | 关于本机 | 高级工具 |
| :---: | :---: | :---: | :---: |
| ![主页](assets/m2392/01_home.png) | ![安装](assets/m2392/02_install.png) | ![关于本机](assets/m2392/03_about.png) | ![高级工具](assets/m2392/04_advanced.png) |

---

## 重要硬件安全警告（必读）

> **严禁在魅族 20 INFINITY（`m2392`）上进入 userspace `fastbootd`！**
>
> - 严禁执行 `fastboot reboot fastboot`、`adb reboot fastboot`，也不要通过任何工具触发进入 `fastbootd`；在 `m2392` 上进入 userspace `fastbootd` 会造成**不可逆硬件损坏**。
> - 严禁执行 `fastboot getvar all`，严禁擅自擦除/刷写 `xbl`、`abl`、`tz`、`hyp`、`devcfg`、`modem`、`dsp`、QCN/EFS 基带及 B 槽位分区。
> - 本仓库已通过 `fastbootd = false` 配置开关在 **UI 菜单、运行时重启命令、BCB/救援模式、控制 socket 及 ramdisk 打包层（直接剔除 `system/bin/fastbootd`）** 全链路彻底屏蔽并移除 `fastbootd`。

---

## 适配亮点与双内核实测

同一份构建产物 `recovery.img` 已在实机上通过 **官方 Flyme 12（Linux 5.15）** 与 **自编译 Linux 6.18.33** 双内核全量验证：

| 验证项目 | 官方 Flyme 12 (`5.15.41-android13`) | Linux `6.18.33` (HyperOS 4 移植内核) |
| :--- | :--- | :--- |
| 显示输出 | BOE NT37290 `1368×3192 @ 120Hz` 原生中文 UI | 同左 |
| 触控输入 | `goodix_ts` 全 10 指 MT Protocol B 多 slot 追踪 + 键盘防误判滚动 | 同左 |
| 震动马达 | PM8550B `qcom-hv-haptics`（整数 Hz 谐振频率解析） | 同左 |
| QRTR / ADSP | 按内核版本自动拉起 `qrtr-ns -f`，通过 `remoteproc` 启动 ADSP | 自动跳过 `qrtr-ns`，通过 `/sys/kernel/boot_adsp/boot` 启动 ADSP |
| 电池遥测 | 电量 / 充电状态 / 温度 / 健康度 / 循环次数 / 电压全读取 | 同左 |
| 数据解密 | `qseecomd` / `ssgtzd` / `keymint` / `gatekeeper@1.0` / `boot@1.2` 全上线 | 全上线，用户 0 CE 锁屏 PIN/密码实测解密成功 |
| USB 与网络 | MTP 文件传输 + ADB + WCN7850 Wi-Fi（`qca_cld3_kiwi_v2`） | 同左 |
| 动态分区刷写 | 内置 `flash-logical` 命令（无需 `fastbootd` 即可安全扩容并刷写 `super` 逻辑分区） | 同左 |
| `fastbootd` 保护 | 全链路彻底移除与拦截 | 同左 |

---

## 相比上游 `kirklin/skyward 0.5.1` 的主要改动

1. **新增设备配置**：[`devices/m2392.toml`](devices/m2392.toml)（面板规格、`fastbootd = false`、模块加载、固件/persist 挂载、`qrtr-ns`/`pd-mapper`/ADSP 服务、WCN7850 WLAN、PM8550B 线性马达与备份/清理规则）。
2. **`fastbootd` 硬安全门控**：`crates/skyward-config`、`crates/skyward-ui`、`crates/skyward`、`crates/skyward-pack` 支持 `fastbootd = false`，UI 隐藏入口、命令/BCB/socket 全拦截、打包时从 ramdisk 剔除 `system/bin/fastbootd`。
3. **双内核兼容（5.15 & 6.18）**：
   - `Service.kernel_prefix` 按 `/proc/sys/kernel/osrelease` 条件启停服务（5.x 启动 `/vendor/bin/qrtr-ns -f`，6.x 自动跳过）；
   - 双路径启动 ADSP（优先 `/sys/kernel/boot_adsp/boot`，不存在时回退 `/sys/class/remoteproc/*adsp*/state`）；
   - `os_version` 支持回退读取 `ro.build.display.id`（同时兼容 HyperOS 与 Flyme）。
4. **触控灵敏度修复**：
   - `crates/skyward/src/input.rs`：引入 `TouchTracker` 追踪 MT Protocol B 全部 10 个 slot，解决双指滚指与快速输入落入非 0 slot 时丢触控问题（含 `aarch64` 真机单元测试）；
   - `crates/skyward-ui/src/app/input.rs`：数字键盘/软键盘 `Action::Type(_)` 独立放宽抖动容错，防止输密码时轻微滑动被误判为页面滚动取消按键。
5. **非小米平台兼容性修复**：
   - `crates/skyward/src/ui.rs`：亮度 `normal_max` 缺失小米 DT 属性时安全回退最大值；
   - `crates/skyward/src/haptics.rs`：兼容整数 Hz（`< 500`，如 `179 Hz`）与十分之一 Hz（`>= 500`）；
   - `crates/skyward-pack/src/mtp.rc`：移除仅限小米平台的 `sys.usb.config_disable=0` 守卫，确保 ADB/MTP 稳定上线。
6. **原生动态分区刷写 CLI**：`crates/skyward/src/main.rs` 新增 `flash-logical <partition> <image>`，调用 `skyward-vab::remake` / `settle` 在 Recovery 中安全扩容并刷写 `super` 内逻辑分区。

---

## 从源码构建

### 环境要求
- Rust `stable` 工具链（已安装 `aarch64-linux-android` target：`rustup target add aarch64-linux-android`）
- `cargo-ndk`（`cargo install cargo-ndk`）
- Android NDK（推荐 `r28c`，设置 `ANDROID_NDK_HOME`）
- 一份魅族 20 INFINITY 官方 `recovery.img`（例如 Flyme 12.5.1.0A 解包所得，用于提取底层 boot header / ramdisk 基础运行库）

### 构建命令

```bash
export ANDROID_NDK_HOME=/path/to/android-ndk-r28c
./scripts/build_m2392.sh --stock /path/to/stock_m2392_recovery.img --test
```

构建完成后会在 `dist/` 生成：
- `dist/Skyward-Recovery-0.5.1-m2392-lhf1a.img`
- `dist/Skyward-Recovery-0.5.1-m2392-lhf1a.img.sha256`

---

## 刷入方法

> 前置条件：手机已解锁 Bootloader，活跃槽位为 **Slot A（`_a`）**。

### 方式一：Bootloader Fastboot 线刷（严禁进入 `fastbootd`）
1. 手机关机后按住 **音量下 + 电源键**（或执行 `adb reboot bootloader`）进入 **Bootloader Fastboot 模式**。
2. 确认未处于 `fastbootd`（`fastboot getvar is-userspace` 不得返回 `yes`），然后执行：
   ```bash
   fastboot set_active a
   fastboot flash recovery_a Skyward-Recovery-0.5.1-m2392-lhf1a.img
   fastboot reboot recovery
   ```
   > 在未修改的官方 Flyme 12 系统上，刷完后建议先直接重启进入一次 Recovery，避免官方系统首次开机自动还原官方 Recovery。

### 方式二：在已有第三方 Recovery 中直接刷入
- 将 `Skyward-Recovery-0.5.1-m2392-lhf1a.img` 拷入手机，在当前 Recovery 中选择刷写镜像至 **Recovery（`recovery_a`）** 分区，完成后重启至 Recovery 即可。

### 常用入口提示
- **文件管理**：主页 → **高级 → 文件管理**（或在主页顶部搜索框输入「文件」/ `wjgl`）。
- **锁屏解密**：主页 → **解密**，输入锁屏 PIN/密码解锁内部存储。
- **动态分区命令行刷写（ADB）**：
  ```bash
  adb shell "umount /vendor_dlkm; ln -sf /system/bin/recovery /tmp/skyward && /tmp/skyward flash-logical vendor_dlkm /tmp/vendor_dlkm.img && rm -f /tmp/skyward"
  ```

---

## 开源协议与致谢

- 本项目遵循 **[GNU General Public License v3.0 or later (GPL-3.0-or-later)](LICENSE)** 协议开源，完整保留上游版权与许可证声明。
- 衷心感谢上游项目 **[kirklin/skyward](https://github.com/kirklin/skyward)**（`Copyright (C) 2026 Kirk Lin`）提供的优秀 Rust Recovery 框架。
- 本机移植、安全适配与维护：**令和为一（[lhf1a](https://github.com/lhf1a)）**。

### m2392: secondary system and data

For the development device with a known PixelOS secondary, pass `--active-android-runtime` to `scripts/build_m2392.sh --stock STOCK_RECOVERY.img`. Recovery verifies the active A-slot boot set and the exact supported secondary root image before read-only partition mapping. It then discovers the original Android hardware services from the same partition set used for build properties. This path does not relax KeyMint, file encryption, or credential checks, and it is not a generic reader for arbitrary secondary images. The tested profiles are exact dev2, dev7 and dev8 images. New builds require their own validation profile.

The separate `--native-build-version` option retains the identity of an actual matching Recovery base; it is mutually exclusive with `--active-android-runtime`. Neither option changes the m2392 prohibition on userspace fastbootd. See the workspace rules before performing any device writes. Do not format encrypted userdata in response to a failed decryption attempt.
