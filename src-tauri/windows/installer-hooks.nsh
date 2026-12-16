!macro NSIS_HOOK_POSTINSTALL
  ${If} ${Silent}
  ${OrIf} $PassiveMode = 1
    Goto sonidos_cable_done
  ${EndIf}

  ClearErrors
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --needs-vb-cable' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
    Goto sonidos_cable_done
  ${EndIf}

  MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 \
    "¿Querés instalar VB-CABLE para compartir sonidos en Discord y otros chats de voz?$\r$\n$\r$\nEl paquete está incluido. Windows te pedirá permiso de administrador y, si instalás el controlador, tendrás que reiniciar.$\r$\n$\r$\nVB-CABLE es donationware de VB-Audio. Podés apoyar el proyecto en www.vb-cable.com." \
    /SD IDNO IDNO sonidos_cable_done

  DetailPrint "Abriendo el instalador de VB-CABLE..."
  ClearErrors
  ExecWait '"$INSTDIR\${MAINBINARYNAME}.exe" --install-vb-cable' $0
  ${If} ${Errors}
  ${OrIf} $0 != 0
    MessageBox MB_OK|MB_ICONINFORMATION "Sonidos quedó instalado. Podés volver a intentar la instalación de VB-CABLE desde Configurar audio."
  ${Else}
    MessageBox MB_OK|MB_ICONINFORMATION "Si instalaste el controlador de VB-CABLE, reiniciá Windows para habilitarlo."
  ${EndIf}

  sonidos_cable_done:
    ClearErrors
!macroend
