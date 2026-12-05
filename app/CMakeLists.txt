# SPDX-License-Identifier: AGPL-3.0-or-later
add_subdirectory(qml/Style)

qt_add_library(paperline_ui STATIC)
qt_add_qml_module(paperline_ui
  URI Paperline
  VERSION 1.0
  QML_FILES qml/Main.qml
  SOURCES src/pagecanvas.h src/pagecanvas.cpp
  IMPORT_PATH ${PAPERLINE_CXXQT_QML_IMPORT_DIR}
)
target_include_directories(paperline_ui PUBLIC src)
target_link_libraries(paperline_ui PUBLIC Qt::Quick pl_bridge paperline_style)

# Links an executable against the UI: the static QML module plugins, and paperline_bridge_qml, the target
# cxx_qt_import_qml_module creates for Paperline.Bridge. That one is linked into each executable because cxx-qt's book
# (CMake integration chapter) links the _qml_module target into the executable. As Qt documents for static QML
# modules, an executable that loads QML also names both plugins with Q_IMPORT_QML_PLUGIN (PaperlinePlugin,
# Paperline_StylePlugin).
function(paperline_link_ui target)
  target_link_libraries(${target} PRIVATE paperline_ui paperline_uiplugin paperline_styleplugin paperline_bridge_qml)
  # The bridge staticlib carries MuPDF and the C libraries MuPDF vendors (FreeType, zlib, libjpeg, jbig2dec). Without
  # this option the linker exports every one of their symbols that a system library references, and at run time
  # libQt6Gui, libfontconfig, libharfbuzz, libfreetype itself, libpng and libQt6Core bind to MuPDF's copies instead of
  # /usr/lib. --exclude-libs keeps all of that archive's symbols out of the dynamic symbol table; MuPDF still calls its
  # own copies, and the system libraries call theirs.
  target_link_options(${target} PRIVATE "LINKER:--exclude-libs,$<TARGET_FILE_NAME:pl_bridge-static>")
  # tests/CMakeLists.txt checks the dynamic symbol table of every executable registered here (exports_<target>).
  set_property(GLOBAL APPEND PROPERTY PAPERLINE_BRIDGE_EXECUTABLES ${target})
endfunction()

qt_add_executable(paperline src/main.cpp)
# --version and Qt.application.version: the Cargo workspace version (root CMakeLists.txt).
target_compile_definitions(paperline PRIVATE PAPERLINE_VERSION="${PAPERLINE_VERSION}")
paperline_link_ui(paperline)
