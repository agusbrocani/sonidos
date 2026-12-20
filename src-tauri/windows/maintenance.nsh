; SPDX-License-Identifier: Apache-2.0 OR MIT
; Legacy MSI discovery adapted from the Tauri 2.13.0 reinstall page.

Var WixSearchIndex
Var WixSearchKey
Var WixSearchResult
Var WixDisplayName
Var WixPublisher
Var WixUninstallString
Var WixMsiexecOffset

Var SonidosOperation
Var SonidosUpdate
Var SonidosReinstall
Var SonidosUninstall
Var SonidosExistingNsis

Function FindWixInstall
  StrCpy $WixSearchResult ""
  StrCpy $WixSearchIndex 0
  wix_loop:
    EnumRegKey $WixSearchKey HKLM "${WINDOWSUNINSTKEY}" $WixSearchIndex
    StrCmp $WixSearchKey "" wix_loop_done ; Exit loop if there is no more keys to loop on
    IntOp $WixSearchIndex $WixSearchIndex + 1
    ReadRegStr $WixDisplayName HKLM "${WINDOWSUNINSTKEY}\$WixSearchKey" "DisplayName"
    ReadRegStr $WixPublisher HKLM "${WINDOWSUNINSTKEY}\$WixSearchKey" "Publisher"
    StrCmp "$WixDisplayName$WixPublisher" "${PRODUCTNAME}${MANUFACTURER}" 0 wix_loop
    ; Only installations that are uninstalled through `msiexec` were installed by WiX
    ReadRegStr $WixUninstallString HKLM "${WINDOWSUNINSTKEY}\$WixSearchKey" "UninstallString"
    ${StrCase} $WixUninstallString $WixUninstallString "L"
    ${StrLoc} $WixMsiexecOffset $WixUninstallString "msiexec" ">"
    StrCmp $WixMsiexecOffset 0 0 wix_loop_done
    StrCpy $WixSearchResult "${WINDOWSUNINSTKEY}\$WixSearchKey"
  wix_loop_done:
FunctionEnd

Function PageSonidosMaintenance
  ${If} $UpdateMode = 1
    Abort
  ${EndIf}

  StrCpy $SonidosExistingNsis ""
  Call FindWixInstall
  ${If} $WixSearchResult != ""
    StrCpy $WixUninstallKey $WixSearchResult
    ReadRegStr $ExistingVersion HKLM "$WixUninstallKey" "DisplayVersion"
  ${Else}
    ReadRegStr $SonidosExistingNsis SHCTX "${UNINSTKEY}" "UninstallString"
    ${If} $SonidosExistingNsis == ""
      Abort
    ${EndIf}
    ReadRegStr $ExistingVersion SHCTX "${UNINSTKEY}" "DisplayVersion"
  ${EndIf}

  nsis_tauri_utils::SemverCompare "${VERSION}" $ExistingVersion
  Pop $VersionCompareResult

  ${If} $PassiveMode = 1
    ${If} $WixUninstallKey != ""
      Call RemoveSonidosMsi
    ${EndIf}
    Abort
  ${EndIf}

  !insertmacro MUI_HEADER_TEXT "Administrar Sonidos" "Elegí qué querés hacer con la instalación existente."
  nsDialogs::Create 1018
  Pop $0
  ${If} $0 == error
    Abort
  ${EndIf}

  ${NSD_CreateLabel} 0 0 100% 18u "Versión instalada: $ExistingVersion    Versión del instalador: ${VERSION}"
  Pop $0
  ${NSD_CreateRadioButton} 0 22u 100% 11u "Actualizar Sonidos"
  Pop $SonidosUpdate
  ${NSD_CreateLabel} 12u 35u -12u 20u "Instala la versión nueva y conserva tus atajos, preferencias y biblioteca."
  Pop $0
  ${NSD_CreateRadioButton} 0 58u 100% 11u "Reinstalar Sonidos"
  Pop $SonidosReinstall
  ${NSD_CreateLabel} 12u 71u -12u 22u "Reemplaza la aplicación y limpia cachés y temporales. Conserva tus atajos, preferencias y sonidos."
  Pop $0
  ${NSD_CreateRadioButton} 0 96u 100% 11u "Desinstalar Sonidos"
  Pop $SonidosUninstall
  ${NSD_CreateLabel} 12u 109u -12u 25u "Borra Sonidos, sus datos y su papelera. Conserva la biblioteca de MP3 y sus categorías."
  Pop $0

  ${If} $VersionCompareResult != 1
    EnableWindow $SonidosUpdate 0
  ${EndIf}
  ${If} $VersionCompareResult = -1
    EnableWindow $SonidosReinstall 0
  ${EndIf}

  ${If} $SonidosOperation == "uninstall"
  ${OrIf} $VersionCompareResult = -1
    ${NSD_Check} $SonidosUninstall
  ${ElseIf} $SonidosOperation == "reinstall"
  ${OrIf} $VersionCompareResult != 1
    ${NSD_Check} $SonidosReinstall
  ${Else}
    ${NSD_Check} $SonidosUpdate
  ${EndIf}
  nsDialogs::Show
FunctionEnd

Function LeaveSonidosMaintenance
  ${NSD_GetState} $SonidosUninstall $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $SonidosOperation "uninstall"
    MessageBox MB_YESNO|MB_ICONEXCLAMATION|MB_DEFBUTTON2 "¿Desinstalar Sonidos y borrar los atajos, las preferencias y el contenido de su papelera? La biblioteca se conservará." IDYES +2
    Abort
    Call RemoveSonidosFromSetup
    Quit
  ${EndIf}

  ${NSD_GetState} $SonidosReinstall $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $SonidosOperation "reinstall"
  ${Else}
    StrCpy $SonidosOperation "update"
  ${EndIf}

  ${If} $WixUninstallKey != ""
    Call RemoveSonidosMsi
  ${EndIf}
FunctionEnd

Function SkipExistingInstallDirectory
  Call SkipIfPassive
  ${If} $SonidosExistingNsis != ""
    Abort
  ${EndIf}
FunctionEnd

Function PrepareSonidosReinstall
  InitPluginsDir
  File "/oname=$PLUGINSDIR\sonidos-maintenance.exe" "${MAINBINARYSRCPATH}"
  ClearErrors
  ExecWait '"$PLUGINSDIR\sonidos-maintenance.exe" --installer-reinstall' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
    Abort "No se pudieron limpiar los recursos de Sonidos. Cerrá la aplicación y comprobá que su carpeta y biblioteca estén disponibles."
  ${EndIf}
FunctionEnd

Function RemoveSonidosFromSetup
  ${If} $WixUninstallKey != ""
    Call RemoveSonidosMsi
  ${Else}
    ReadRegStr $PreviousInstallDir SHCTX "${MANUPRODUCTKEY}" ""
    ${If} $PreviousInstallDir == ""
      MessageBox MB_ICONSTOP "No se encontró la ubicación de Sonidos. Usá Aplicaciones instaladas de Windows para desinstalar."
      Abort
    ${EndIf}
    !insertmacro CheckIfAppIsRunning "$PreviousInstallDir\${MAINBINARYNAME}.exe" "${PRODUCTNAME}"
  ${EndIf}

  ; The bundled helper applies the same cleanup even to installations made
  ; with an older setup that only offered an optional data deletion checkbox.
  InitPluginsDir
  File "/oname=$PLUGINSDIR\sonidos-maintenance.exe" "${MAINBINARYSRCPATH}"
  ClearErrors
  ExecWait '"$PLUGINSDIR\sonidos-maintenance.exe" --installer-uninstall' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
    MessageBox MB_ICONSTOP "No se pudieron borrar los datos de Sonidos. Cerrá la aplicación y comprobá que su carpeta y biblioteca estén disponibles."
    Abort
  ${EndIf}

  ${If} $SonidosExistingNsis != ""
    ClearErrors
    ExecWait '$SonidosExistingNsis /S _?=$PreviousInstallDir' $0
    ${If} ${Errors}
    ${OrIf} $0 != 0
      MessageBox MB_ICONSTOP "No se pudo quitar la instalación anterior de Sonidos."
      Abort
    ${EndIf}
    Delete "$PreviousInstallDir\uninstall.exe"
    RMDir "$PreviousInstallDir"
    DeleteRegKey SHCTX "${MANUPRODUCTKEY}"
    DeleteRegKey /ifempty SHCTX "${MANUKEY}"
  ${EndIf}
FunctionEnd

Function RemoveSonidosMsi
  ReadRegStr $1 HKLM "$WixUninstallKey" "UninstallString"
  HideWindow
  ClearErrors
  ExecWait '$1' $0
  BringToFront
  ${If} ${Errors}
  ${OrIf} $0 != 0
    MessageBox MB_ICONSTOP "No se pudo quitar la instalación MSI anterior de Sonidos."
    Abort
  ${EndIf}
FunctionEnd
