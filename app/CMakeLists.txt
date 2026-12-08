# SPDX-License-Identifier: AGPL-3.0-or-later
add_subdirectory(qml/Style)

# One QML module for every screen (spec §5.4); subdirectories are file paths, not module URIs. Every
# file of contract C8 is listed here by Task E1; later tasks fill files and never edit this list.
set(PAPERLINE_QML_FILES
  qml/Main.qml
  qml/controls/PlButton.qml qml/controls/SplitButton.qml qml/controls/Chip.qml qml/controls/Segmented.qml
  qml/controls/PlTextField.qml qml/controls/KeyCap.qml qml/controls/Card.qml qml/controls/Toast.qml
  qml/controls/ToastHost.qml qml/controls/Sheet.qml qml/controls/PlToolTip.qml qml/controls/Icon.qml
  qml/controls/CodeBoxes.qml qml/controls/ProgressRing.qml
  qml/library/LibraryScreen.qml qml/library/IconRail.qml qml/library/DocCard.qml qml/library/DocListRow.qml
  qml/library/LibraryInspector.qml qml/library/SyncCard.qml qml/library/FilterRow.qml
  qml/firstrun/FirstRun.qml qml/firstrun/StepWelcome.qml qml/firstrun/StepServer.qml qml/firstrun/StepCode.qml
  qml/firstrun/StepTablet.qml qml/firstrun/StepPaired.qml
  qml/settings/SettingsScreen.qml qml/settings/AccountCard.qml qml/settings/TabletCard.qml
  qml/settings/AppearanceCard.qml qml/settings/ShortcutsCard.qml qml/settings/AboutSheet.qml
  qml/settings/BackupDialog.qml
  qml/editor/EditorWindow.qml qml/editor/EditorHeader.qml qml/editor/ToolTray.qml qml/editor/ToolRail.qml
  qml/editor/Filmstrip.qml qml/editor/PageOverview.qml qml/editor/EditorInspector.qml
  qml/editor/LayersSection.qml qml/editor/PageTab.qml qml/editor/InfoTab.qml qml/editor/FindBar.qml
  qml/editor/PasswordSheet.qml qml/editor/LinkPreview.qml
  qml/dialogs/ExportDialog.qml
)

qt_add_library(paperline_ui STATIC)
qt_add_qml_module(paperline_ui
  URI Paperline
  VERSION 1.0
  QML_FILES ${PAPERLINE_QML_FILES}
  SOURCES
    src/bridgeinstances.h src/bridgeinstances.cpp src/canvasinput.h src/canvasinput.cpp
    src/inkmaterial.h src/inkmaterial.cpp src/pagecanvas.h src/pagecanvas.cpp src/textlayout.h src/textlayout.cpp
    src/singleinstance.h src/singleinstance.cpp
    src/thumbprovider.h src/thumbprovider.cpp src/tilecache.h src/tilecache.cpp src/windows.h src/windows.cpp
  IMPORT_PATH ${PAPERLINE_BRIDGE_TOOLING_DIR}
)
add_dependencies(paperline_ui paperline_bridge_tooling)
qt_add_shaders(paperline_ui "paperline_shaders"
  PREFIX "/qt/qml/Paperline"
  FILES shaders/ink_capsule.vert shaders/ink_capsule.frag shaders/ink_fill.vert shaders/ink_translucent.frag
        shaders/highlight.frag shaders/ink_texture.vert shaders/ink_texture.frag
)
target_include_directories(paperline_ui PUBLIC src ${CMAKE_SOURCE_DIR}/crates/pl_bridge/include)
target_link_libraries(paperline_ui PUBLIC Qt::Quick Qt::QuickControls2 Qt::Svg pl_bridge paperline_style)
# InkStrokeNode and InkLayerNode use QRhi; Qt ships <rhi/qrhi.h> only in its private include directories (E11).
# Only the headers (the symbols are in Qt::Gui), so the executables never inherit its link interface (XKB::XKB).
# Packaging note (global-constraints 2026-12-07): private API ties the build to the Qt minor version (6.12). Qt's
# warning that says so is silenced for this one find_package only.
block(SCOPE_FOR VARIABLES)
  set(QT_NO_PRIVATE_MODULE_WARNING ON)
  find_package(Qt6 REQUIRED COMPONENTS GuiPrivate)
endblock()
target_include_directories(paperline_ui PRIVATE $<TARGET_PROPERTY:Qt::GuiPrivate,INTERFACE_INCLUDE_DIRECTORIES>)
# Development builds (test seams on) also find the fonts next to the build tree; packaging turns the
# seams off, so no build path is compiled into a released binary.
if(PAPERLINE_TEST_SEAMS)
  target_compile_definitions(paperline_ui PUBLIC PAPERLINE_DEV_FONT_DIR="${PAPERLINE_FONT_BUILD_DIR}")
endif()

# The bundled fonts (spec §8.9): copied next to the build for development and tests, installed for
# packages. main.cpp loads them from PAPERLINE_FONT_DIR, ../share/paperline/fonts or this directory.
file(GLOB PAPERLINE_FONT_FILES CONFIGURE_DEPENDS ${CMAKE_SOURCE_DIR}/assets/fonts/*.ttf ${CMAKE_SOURCE_DIR}/assets/fonts/*.txt)
add_custom_target(paperline_fonts ALL
  COMMAND ${CMAKE_COMMAND} -E make_directory ${PAPERLINE_FONT_BUILD_DIR}
  COMMAND ${CMAKE_COMMAND} -E copy_if_different ${PAPERLINE_FONT_FILES} ${PAPERLINE_FONT_BUILD_DIR}
  VERBATIM)
add_dependencies(paperline_ui paperline_fonts)
install(FILES ${PAPERLINE_FONT_FILES} DESTINATION share/paperline/fonts)

# Links an executable against the UI: the static QML module plugins, and paperline_bridge_qml, the target
# cxx_qt_import_qml_module creates for Paperline.Bridge. That one is linked into each executable because cxx-qt's book
# (CMake integration chapter) links the _qml_module target into the executable. As Qt documents for static QML
# modules, an executable that loads QML also names both plugins with Q_IMPORT_QML_PLUGIN (PaperlinePlugin,
# Paperline_StylePlugin).
function(paperline_link_ui target)
  target_link_libraries(${target} PRIVATE paperline_ui paperline_uiplugin paperline_styleplugin paperline_bridge_qml)
  # The root CMakeLists.txt checks the dynamic symbol table of every executable registered here (exports_all),
  # because each one links the bridge archive and pl_bridge's --exclude-libs option must hold for it.
  set_property(GLOBAL APPEND PROPERTY PAPERLINE_BRIDGE_EXECUTABLES ${target})
endfunction()

qt_add_executable(paperline src/main.cpp)
# --version and Qt.application.version: the Cargo workspace version (root CMakeLists.txt).
target_compile_definitions(paperline PRIVATE PAPERLINE_VERSION="${PAPERLINE_VERSION}")
paperline_link_ui(paperline)
