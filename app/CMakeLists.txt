# SPDX-License-Identifier: AGPL-3.0-or-later
set_source_files_properties(qml/Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)

qt_add_library(paperline_ui STATIC)
qt_add_qml_module(paperline_ui
  URI Paperline
  VERSION 1.0
  QML_FILES qml/Main.qml qml/Theme.qml
  SOURCES src/pagecanvas.h src/pagecanvas.cpp
  IMPORT_PATH ${CMAKE_BINARY_DIR}/cxxqt/qml_modules
)
target_include_directories(paperline_ui PUBLIC src)
target_link_libraries(paperline_ui PUBLIC Qt::Quick pl_bridge)

qt_add_executable(paperline src/main.cpp)
target_link_libraries(paperline PRIVATE paperline_ui paperline_uiplugin paperline_bridge_qml)
