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
  qml/settings/BackupDialog.qml qml/settings/BackupList.qml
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
    src/perfmarks.h src/perfmarks.cpp src/singleinstance.h src/singleinstance.cpp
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
  # Task F2c: the scenario driver (`paperline --scenario <file> --scenario-out <dir>`), so a release package has no
  # automation entry point; main.cpp compiles its part under PAPERLINE_HAS_SCENARIO.
  target_sources(paperline_ui PRIVATE
    src/scenario/scenariofile.h src/scenario/scenariofile.cpp src/scenario/scenariorunner.h
    src/scenario/scenariorunner.cpp src/scenario/inputsynth.h src/scenario/inputsynth.cpp
    src/scenario/procsample.h src/scenario/procsample.cpp src/scenario/invoke.h)
  target_compile_definitions(paperline_ui PUBLIC PAPERLINE_HAS_SCENARIO=1)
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

# --- Task E2 (CR-E2-1): controls added after the scaffold, the English catalogue, UI lint tests ---
set_source_files_properties(qml/controls/Gates.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
qt_target_qml_sources(paperline_ui
  QML_FILES qml/controls/PlSelect.qml qml/controls/PlCheckBox.qml qml/controls/PlMenu.qml
            qml/controls/PlShortcut.qml qml/controls/Gates.qml
)

# --- Task E15 fix round 3 (U1): the paths of file and folder dialogs, for every dialog of the app ---
set_source_files_properties(qml/controls/DialogPath.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
qt_target_qml_sources(paperline_ui QML_FILES qml/controls/DialogPath.qml)

# SET-02: English ships; app/i18n/paperline_en.ts carries the English plural forms. scripts/update-translations.sh
# refreshes it; main.cpp loads :/i18n/paperline_<language>.qm. Qt 6.7+ form without a leading target (the target
# form is the legacy signature Qt 7 removes); rcc depends on the .qm through the resource below.
find_package(Qt6 6.12 REQUIRED COMPONENTS LinguistTools)
qt_add_lrelease(
  TS_FILES ${CMAKE_CURRENT_SOURCE_DIR}/i18n/paperline_en.ts
  LRELEASE_TARGET paperline_lrelease
  QM_FILES_OUTPUT_VARIABLE PAPERLINE_QM_FILES
)
qt_add_resources(paperline_ui "paperline_translations"
  PREFIX "/i18n"
  BASE ${CMAKE_CURRENT_BINARY_DIR}
  FILES ${PAPERLINE_QM_FILES}
)
# The Makefile generator writes the .qm rule into paperline_ui too (rcc reads the file); building paperline_lrelease
# first keeps a parallel make from running two lrelease processes on it (add_custom_command documentation).
add_dependencies(paperline_ui paperline_lrelease)

# The UI lint and workflow tests. This directory is processed before the root CMakeLists.txt runs include(CTest), and
# an add_test() made here then is silently dropped (no CTestTestfile for app/), so the tests are added at the end of
# the root directory, where BUILD_TESTING is known, like every other test.
function(paperline_add_ui_lint_tests)
  if(NOT BUILD_TESTING)
    return()
  endif()
  foreach(check IN ITEMS check-qstr check-qml-tokens)
    add_test(NAME ${check}_lint COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/${check}.sh WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
  endforeach()
  add_test(NAME translations_current COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/update-translations.sh --check
    WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
  add_test(NAME translations_selftest COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/tests/update-translations.test.sh
    WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
  add_test(NAME icons_selftest COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/tests/icons.test.sh
    WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
  add_test(NAME lint_scripts_selftest
    COMMAND bash -c "bash scripts/tests/check-qstr.test.sh && bash scripts/tests/check-qml-tokens.test.sh"
    WORKING_DIRECTORY ${CMAKE_SOURCE_DIR})
endfunction()
cmake_language(DEFER DIRECTORY ${CMAKE_SOURCE_DIR} CALL paperline_add_ui_lint_tests)

# --- Task G54: native file and folder dialogs through the XDG desktop portal (main.cpp asks Qt for the theme) ---
# Qt D-Bus: portaltheme.cpp asks the session bus whether the portal's FileChooser answers before native dialogs are
# used (guardPortalFileDialogs). QtGui itself already loads the D-Bus library on Linux.
find_package(Qt6 6.12 REQUIRED COMPONENTS DBus)
target_sources(paperline_ui PRIVATE src/portaltheme.h src/portaltheme.cpp)
target_link_libraries(paperline_ui PRIVATE Qt::DBus)
