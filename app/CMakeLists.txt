# SPDX-License-Identifier: AGPL-3.0-or-later
add_subdirectory(qml/Style)

qt_add_library(paperline_ui STATIC)
qt_add_qml_module(paperline_ui
  URI Paperline
  VERSION 1.0
  QML_FILES qml/Main.qml
  SOURCES src/pagecanvas.h src/pagecanvas.cpp
  IMPORT_PATH ${PAPERLINE_BRIDGE_TOOLING_DIR}
)
add_dependencies(paperline_ui paperline_bridge_tooling)
target_include_directories(paperline_ui PUBLIC src)
target_link_libraries(paperline_ui PUBLIC Qt::Quick pl_bridge paperline_style)

# Links an executable against the UI: the static QML module plugins, and paperline_bridge_qml, the target
# cxx_qt_import_qml_module creates for Paperline.Bridge. That one is linked into each executable because cxx-qt's book
# (CMake integration chapter) links the _qml_module target into the executable. As Qt documents for static QML
# modules, an executable that loads QML also names both plugins with Q_IMPORT_QML_PLUGIN (PaperlinePlugin,
# Paperline_StylePlugin).
function(paperline_link_ui target)
  target_link_libraries(${target} PRIVATE paperline_ui paperline_uiplugin paperline_styleplugin paperline_bridge_qml)
  # The root CMakeLists.txt checks the dynamic symbol table of every executable registered here (exports_<target>),
  # because each one links the bridge archive and pl_bridge's --exclude-libs option must hold for it.
  set_property(GLOBAL APPEND PROPERTY PAPERLINE_BRIDGE_EXECUTABLES ${target})
endfunction()

qt_add_executable(paperline src/main.cpp)
# --version and Qt.application.version: the Cargo workspace version (root CMakeLists.txt).
target_compile_definitions(paperline PRIVATE PAPERLINE_VERSION="${PAPERLINE_VERSION}")
paperline_link_ui(paperline)
