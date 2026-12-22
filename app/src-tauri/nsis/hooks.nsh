; Wispmouse look for the installer and uninstaller (included by Tauri before the pages are defined).
; Dark header band and welcome/finish pages in the app's colours; buttons and lists stay native Windows controls.
!define MUI_BGCOLOR "1F2024"
!define MUI_TEXTCOLOR "ECECE6"
!define MUI_HEADER_TRANSPARENT_TEXT
!define MUI_HEADERIMAGE_RIGHT
!define MUI_FINISHPAGE_LINK "github.com/raflirasss/WispMouse"
!define MUI_FINISHPAGE_LINK_LOCATION "https://github.com/raflirasss/WispMouse"
!define MUI_FINISHPAGE_LINK_COLOR "BEF264"
; Themed Windows checkboxes ignore the text colour (black on the dark finish page), so MUI draws them classic.
!define MUI_FORCECLASSICCONTROLS
