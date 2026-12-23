; Wispmouse look for the installer and uninstaller (included by Tauri before the pages are defined).
; Same colours as the website: pale blue air with dark ink. Always light, because the buttons, lists and
; licence box are native Windows controls that stay light with black text, also in Windows dark mode.
!define MUI_BGCOLOR "E3EAF1"
!define MUI_TEXTCOLOR "1B2733"
!define MUI_HEADER_TRANSPARENT_TEXT
!define MUI_HEADERIMAGE_RIGHT
!define MUI_FINISHPAGE_LINK "wispmouse.rafliras.site"
!define MUI_FINISHPAGE_LINK_LOCATION "https://wispmouse.rafliras.site"
!define MUI_FINISHPAGE_LINK_COLOR "1F4E7D"

; The copyright line at the bottom is faint grey by default: make it readable.
; MUI draws it with two labels on top of each other, so both get the same colour.
!define MUI_CUSTOMFUNCTION_GUIINIT WispmouseGuiInit
!define MUI_CUSTOMFUNCTION_UNGUIINIT un.WispmouseGuiInit
!macro WISPMOUSE_GUIINIT un
  Function ${un}WispmouseGuiInit
    Push $0
    GetDlgItem $0 $HWNDPARENT 1028
    EnableWindow $0 1
    SetCtlColors $0 "3F5067" "F0F0F0"
    GetDlgItem $0 $HWNDPARENT 1256
    EnableWindow $0 1
    SetCtlColors $0 "3F5067" "F0F0F0"
    Pop $0
  FunctionEnd
!macroend
!insertmacro WISPMOUSE_GUIINIT ""
!insertmacro WISPMOUSE_GUIINIT "un."
