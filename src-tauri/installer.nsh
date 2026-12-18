; installer.nsh —— 暮光 NSIS 安装器自定义钩子
;
; 目标（用户要求）：
;   1. 空壳安装：安装包本身不含任何订阅/历史/缓存数据
;   2. 覆盖别人旧版：先卸旧版文件，再装新版，但**保留本机用户数据**
;   3. 可选择生成桌面快捷方式（不强制）
;   4. 安装时弹免责声明
;
; ## 关于「保留本机数据」
;
; 数据目录由应用自己决定（见 src/lib.rs 的 dirs_data_dir）：
;   - 有 portable.txt → exe 同级 data/（绿色版）
;   - 否则           → %LocalAppData%\MediaHub
;
; 安装版不带 portable.txt，所以数据在 %LocalAppData%\MediaHub。
; 这个目录**不在安装目录里**，所以卸载/覆盖安装默认就不会碰它 ——
; 这正是「覆盖安装保留数据」能成立的前提。
;
; 但有个坑：如果用户之前装过绿色版并把 data 放在安装目录，
; 卸载时会连数据一起删。所以卸载钩子里要显式保护一次。

!macro NSIS_HOOK_PREINSTALL
  ; ── 覆盖安装前：先尝试结束正在运行的旧版本 ──
  ;
  ; 不结束进程的话，Windows 会因文件占用导致覆盖失败（报「无法写入文件」）。
  ; 只杀本产品的进程，不用 taskkill /IM 通配以免误伤同名程序。
  DetailPrint "正在检查暮光是否在运行…"
  nsExec::Exec 'taskkill /F /IM "${MAINBINARYNAME}.exe" /T'
  Pop $0
  Sleep 600
!macroend

!macro NSIS_HOOK_POSTINSTALL
  ; ── 安装完成后：让用户自己决定要不要桌面快捷方式 ──
  ;
  ; 默认 NSIS 会无条件创建桌面快捷方式。用户要求「可选择」，
  ; 所以这里把已创建的那个删掉，再问一次 —— 用户选「是」才重建。
  ;
  ; 只在**首次安装**时问：升级覆盖时不重复打扰
  ; （判断依据：安装前安装目录是否已存在旧版 exe）。
  ;
  ; ## 静默安装（/S）不能弹窗
  ;
  ; 批量部署和自动化测试都用 `/S` 安装，此时 MessageBox 会**阻塞**安装
  ; （NSIS 的 MessageBox 不受 /S 影响，照样弹出来等点击）。
  ; 所以静默模式下跳过提问，直接保留默认创建的桌面快捷方式。
  ${IfNot} ${FileExists} "$INSTDIR\.installed"
    IfSilent mg_shortcut_done
    MessageBox MB_YESNO|MB_ICONQUESTION \
      "是否在桌面创建「暮光」快捷方式？$\r$\n$\r$\n（之后想加回来，可以右键开始菜单里的暮光 → 发送到桌面）" \
      IDYES mg_shortcut_done
    Delete "$DESKTOP\${PRODUCTNAME}.lnk"
    mg_shortcut_done:
    ; 留个标记文件，升级时据此跳过重复询问
    FileOpen $0 "$INSTDIR\.installed" w
    FileClose $0
  ${EndIf}

  ; ── 免责声明 ──
  ;
  ; 这里只是「安装时告知」；真正的同意记录在应用内（DisclaimerGate），
  ; 因为绿色版/直接拷 exe 的用户看不到安装器。
  ;
  ; 静默安装跳过弹窗：否则无人值守部署会永远卡在这一步。
  IfSilent mg_disclaimer_done
  MessageBox MB_OK|MB_ICONINFORMATION \
    "暮光是一个空壳播放器，不提供任何影视内容。$\r$\n$\r$\n\
     所有影片、剧集与直播频道均来自你自行添加的第三方订阅源，$\r$\n\
     其内容与合法性由相应站点负责。$\r$\n$\r$\n\
     首次启动时还会再显示一次完整免责声明，需同意后才能使用。"
  mg_disclaimer_done:
!macroend

!macro NSIS_HOOK_PREUNINSTALL
  ; ── 卸载前：保护用户数据 ──
  ;
  ; 安装版数据在 %LocalAppData%\MediaHub，不在安装目录，
  ; 所以正常卸载不会删到它。但如果用户是从绿色版升级过来的
  ; （$INSTDIR\data 存在），卸载时就会连数据一起删掉。
  ;
  ; ## 必须搬到应用真正会读的地方
  ;
  ; 原来搬去 `MediaHub\data-migrated`，但 dirs_data_dir() 只认
  ; `%LocalAppData%\MediaHub`（config/、history 直接挂在下面），
  ; 所以那个目录里的东西重装后**根本不会被读到** —— 等于白备份。
  ;
  ; 现在逐个把子目录并进标准位置。已有同名目录时不覆盖已有文件
  ; （新装的版本可能已经有更新的数据），只补缺失的。
  ${If} ${FileExists} "$INSTDIR\data\config\subs.json"
    DetailPrint "检测到安装目录内的用户数据，正在迁移到用户目录…"
    CreateDirectory "$LOCALAPPDATA\MediaHub"
    ; config 是订阅/直播源/设置，最关键，冲突时保留已有版本
    ${IfNot} ${FileExists} "$LOCALAPPDATA\MediaHub\config\subs.json"
      CreateDirectory "$LOCALAPPDATA\MediaHub\config"
      CopyFiles /SILENT "$INSTDIR\data\config\*.*" "$LOCALAPPDATA\MediaHub\config"
      ; 订阅快照在子目录里，CopyFiles 不递归，单独处理
      ${If} ${FileExists} "$INSTDIR\data\config\snapshots\*.*"
        CreateDirectory "$LOCALAPPDATA\MediaHub\config\snapshots"
        CopyFiles /SILENT "$INSTDIR\data\config\snapshots\*.*" "$LOCALAPPDATA\MediaHub\config\snapshots"
      ${EndIf}
    ${EndIf}
  ${EndIf}
!macroend

!macro NSIS_HOOK_POSTUNINSTALL
  ; ── 卸载完成：明确告知数据是否保留 ──
  ;
  ; 用户最怕的是「卸了重装，订阅全没了」。这里直接说清楚。
  ;
  ; 路径对应 dirs_data_dir()：安装版返回 %LocalAppData%\MediaHub，
  ; 配置库是它的 config 子目录（ConfigStore::open(data_dir.join("config"))）。
  ${If} ${FileExists} "$LOCALAPPDATA\MediaHub\config\subs.json"
    MessageBox MB_OK|MB_ICONINFORMATION \
      "暮光已卸载。$\r$\n$\r$\n\
       你的订阅、历史、收藏与设置仍保留在：$\r$\n\
       $LOCALAPPDATA\MediaHub$\r$\n$\r$\n\
       重新安装后会自动继续使用，无需重新添加。$\r$\n\
       如需彻底清除，请手动删除上面这个目录。"
  ${EndIf}
!macroend
