# SPDX-License-Identifier: AGPL-3.0-or-later
set(PAPERLINE_TEST_ENV "QT_QPA_PLATFORM=offscreen")

qt_add_executable(tst_qml qml/tst_qml.cpp)
target_link_libraries(tst_qml PRIVATE Qt::QuickTest paperline_ui paperline_uiplugin paperline_bridge_qml)
add_test(NAME tst_qml COMMAND tst_qml -input ${CMAKE_CURRENT_SOURCE_DIR}/qml)
set_tests_properties(tst_qml PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

qt_add_executable(tst_pagecanvas cpp/tst_pagecanvas.cpp)
target_link_libraries(tst_pagecanvas PRIVATE Qt::Test paperline_ui paperline_uiplugin paperline_bridge_qml)
add_test(NAME tst_pagecanvas COMMAND tst_pagecanvas)
set_tests_properties(tst_pagecanvas PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

qt_add_executable(tst_pagecanvas_bench cpp/tst_pagecanvas_bench.cpp)
target_link_libraries(tst_pagecanvas_bench PRIVATE Qt::Test paperline_ui paperline_uiplugin paperline_bridge_qml)
add_test(NAME tst_pagecanvas_bench COMMAND tst_pagecanvas_bench -iterations 1)
set_tests_properties(tst_pagecanvas_bench PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}" LABELS bench)

# The app binary itself: loads Main, renders one frame offscreen and exits 0 (app/src/main.cpp --smoke). It fails
# when Main cannot be created or QML reports any warning; QT_FORCE_STDERR_LOGGING keeps those messages in the output.
add_test(NAME app_smoke COMMAND paperline --smoke)
set_tests_properties(app_smoke PROPERTIES
  ENVIRONMENT "QT_QPA_PLATFORM=offscreen;QT_FORCE_STDERR_LOGGING=1"
  TIMEOUT 60)

# QML lint with zero warnings allowed: the app module (same arguments as Qt's paperline_ui_qmllint
# target) and the test files.
add_test(NAME qmllint_module
  COMMAND Qt6::qmllint --max-warnings 0 @${CMAKE_BINARY_DIR}/app/.rcc/qmllint/paperline_ui.rsp
  WORKING_DIRECTORY ${CMAKE_SOURCE_DIR}/app)
add_test(NAME qmllint_tests
  COMMAND Qt6::qmllint --max-warnings 0 -I ${QT_QML_OUTPUT_DIRECTORY} -I ${CMAKE_BINARY_DIR}/cxxqt/qml_modules
          ${CMAKE_CURRENT_SOURCE_DIR}/qml/tst_main.qml)
set_tests_properties(qmllint_module qmllint_tests PROPERTIES LABELS lint)
