# SPDX-License-Identifier: AGPL-3.0-or-later
# Paperline.Style: the design tokens and the icon files. A leaf module (it imports no other Paperline module), so
# the root Paperline module and every sub-module can import it without an import cycle.
set_source_files_properties(Theme.qml PROPERTIES QT_QML_SINGLETON_TYPE TRUE)
file(GLOB PAPERLINE_ICON_FILES RELATIVE ${CMAKE_CURRENT_SOURCE_DIR} CONFIGURE_DEPENDS icons/*.svg)

qt_add_library(paperline_style STATIC)
qt_add_qml_module(paperline_style
  URI Paperline.Style
  VERSION 1.0
  QML_FILES Theme.qml
  RESOURCES ${PAPERLINE_ICON_FILES} icons/LICENSE-lucide.txt
)
