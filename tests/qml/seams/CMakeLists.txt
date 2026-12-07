# SPDX-License-Identifier: AGPL-3.0-or-later
# Paperline.TestSeams (singleton Seams): QML access to the C++/QML test seams of pl_bridge
# (ffi_core::seam_*), linked into tst_qml only.
qt_add_library(paperline_testseams STATIC)
qt_add_qml_module(paperline_testseams
  URI Paperline.TestSeams
  VERSION 1.0
  SOURCES seams.h seams.cpp
)
target_link_libraries(paperline_testseams PRIVATE paperline_ui)
