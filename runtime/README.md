# runtime/ — 运行时期资源

MediaHub 的播放与多语言源执行依赖以下外部运行时。**目录结构必须保持不变**，
因为 Rust 侧按「exe 所在目录 / runtime / <组件> / <可执行文件>」的固定路径查找。

```
runtime/
├─ mpv/
│  ├─ mpv.exe            ← 必需（播放功能）
│  └─ *.dll              ← mpv 附带的动态库，必须与 exe 同目录
├─ jre/
│  └─ bin/java.exe       ← 可选（仅 JAR 源需要）
├─ python/
│  └─ python.exe         ← 可选（仅 Python 源需要）
├─ node/
│  └─ node.exe           ← 可选（仅 JS / drpy 源需要）
└─ work/                 ← 程序自动使用（每个源的临时工作目录）
```

## 缺失时的行为

**不会导致启动失败。** 这是刻意的设计：用户拿到软件第一眼就能看到界面，
而不是因为缺一个 DLL 直接闪退。

对应源在运行时池里会返回明确的中文错误，例如：

- 缺 mpv → 播放时提示「未找到播放器核心：…\runtime\mpv\mpv.exe（请确认 runtime 目录完整）」
- 缺 java → JAR 源提示「缺少 Java 宿主」或回退到系统 PATH 上的 `java`
- 缺 python / node → 对应类型的源不可用，其它源不受影响

## 各组件获取方式

### mpv（必需）

从 <https://mpv.io/installation/> 下载 Windows 构建（推荐 shinchiro 的 builds），
解压后把所有文件（`mpv.exe` + 全部 `*.dll`）放进 `runtime/mpv/`。

**必须整目录复制**：mpv 依赖同目录的 `libav*.dll`、`libmpv-2.dll` 等，
只拷 `mpv.exe` 会因为找不到 DLL 直接无法启动。

### JRE（仅 JAR 源需要）

用 `jlink` 裁剪，避免带上整个 JDK（约 180MB）：

```powershell
$mods = 'java.base,java.compiler,java.datatransfer,java.desktop,java.instrument,' +
        'java.logging,java.management,java.management.rmi,java.naming,java.net.http,' +
        'java.prefs,java.rmi,java.scripting,java.se,java.security.jgss,java.security.sasl,' +
        'java.sql,java.sql.rowset,java.transaction.xa,java.xml,java.xml.crypto,' +
        'jdk.crypto.cryptoki,jdk.crypto.ec,jdk.unsupported,jdk.zipfs,' +
        # ★ 下面两个缺一不可，见「字符集」说明
        'jdk.charsets,jdk.localedata'
jlink --add-modules $mods `
      --strip-debug --compress=2 --no-header-files --no-man-pages `
      --output runtime\jre
```

注意：`--compress=2` 在 JDK 21 已弃用，在 21+ 上必须写 `zip-6`。
产出约 55–60MB。

#### ★ 字符集模块不能漏（真实事故）

`jdk.charsets` / `jdk.localedata` **必须显式加进去**。裁剪掉的 JRE 只带
`java.base` 里的标准字符集（UTF-8 / ISO-8859-1 / GBK / GB18030…），
而 `gb2312`、`Big5` 等大量中文站点用的编码**在 `jdk.charsets` 里**。

漏了它们的后果不是「乱码」，而是直接抛异常、整站不可用：

```text
java.lang.ExceptionInInitializerError:
  Exception java.nio.charset.UnsupportedCharsetException: gb2312
```

2026-12-21 实测：内置 JRE 只有 25 个模块、不含 `jdk.charsets`，
导致「柠檬」等站点搜索能出结果、**详情页永远打不开**。
补齐后同一站点详情 26 集、播放直链正常。

验证方法（两条都通过才算合格）：

```powershell
runtime\jre\bin\java.exe --list-modules | Select-String 'charsets|localedata'
# 期望两行都出现
```

### Python（仅 Python 源需要）

推荐 <https://github.com/astral-sh/python-build-standalone> 的 Windows 构建，
或 Python 官方 embeddable zip。解压到 `runtime/python/`，然后预装源需要的依赖：

```powershell
runtime\python\python.exe -m pip install --target runtime\python\Lib\site-packages requests lxml pycryptodome
```

### Node（仅 JS / drpy 源需要）

下载 Node.js Windows x64 版，把 `node.exe` 单独放进 `runtime/node/` 即可
（脚本宿主只依赖标准库；若源需要 npm 包，需把 `node_modules` 一并放入并在源里 resolve）。

## 便携版说明

`scripts/build.ps1` 会把 `runtime/` 与 `sidecars/` 一起复制到 `dist-portable/`，
并在该目录放一个 `portable.txt`。存在该文件时，配置文件写到 exe 同级的 `data/`，
而不是 `%LocalAppData%\MediaHub`——这样整个目录可以拷到 U 盘里带走。
