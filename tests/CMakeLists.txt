# SPDX-License-Identifier: AGPL-3.0-or-later
set(PAPERLINE_TEST_ENV "QT_QPA_PLATFORM=offscreen")

qt_add_executable(tst_qml qml/tst_qml.cpp)
target_link_libraries(tst_qml PRIVATE Qt::QuickTest)
# The Cargo workspace version (root CMakeLists.txt); tst_main.qml compares AppInfo.version with it.
target_compile_definitions(tst_qml PRIVATE PAPERLINE_VERSION="${PAPERLINE_VERSION}")
paperline_link_ui(tst_qml)
add_test(NAME tst_qml COMMAND tst_qml -input ${CMAKE_CURRENT_SOURCE_DIR}/qml)
set_tests_properties(tst_qml PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

qt_add_executable(tst_pagecanvas cpp/tst_pagecanvas.cpp)
target_link_libraries(tst_pagecanvas PRIVATE Qt::Test)
paperline_link_ui(tst_pagecanvas)
add_test(NAME tst_pagecanvas COMMAND tst_pagecanvas)
set_tests_properties(tst_pagecanvas PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

qt_add_executable(tst_pagecanvas_bench cpp/tst_pagecanvas_bench.cpp)
target_link_libraries(tst_pagecanvas_bench PRIVATE Qt::Test)
paperline_link_ui(tst_pagecanvas_bench)
add_test(NAME tst_pagecanvas_bench COMMAND tst_pagecanvas_bench -iterations 1)
set_tests_properties(tst_pagecanvas_bench PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}" LABELS bench)

# The app binary itself: loads Main, renders one frame offscreen and exits 0 (app/src/main.cpp --smoke). It fails when
# Main cannot be created, when Qt.application.version differs from AppInfo.version, or when anything logs a warning,
# critical or fatal message (QML or C++); QT_FORCE_STDERR_LOGGING keeps those messages in the output.
# Scope: messages from argument parsing up to the first frame, plus the engine and window teardown. Warnings that only
# later timers, animations or input would trigger are out of scope, and so is QGuiApplication's own construction.
add_test(NAME app_smoke COMMAND paperline --smoke)
set_tests_properties(app_smoke PROPERTIES
  ENVIRONMENT "QT_QPA_PLATFORM=offscreen;QT_FORCE_STDERR_LOGGING=1"
  TIMEOUT 60)

# QML lint with zero warnings allowed (MaxWarnings=0 in the repository's .qmllint.ini). Nothing is listed by hand:
# - qmllint_files builds Qt's all_qmllint target, which lints every file of every qt_add_qml_module module;
# - qmllint_modules builds all_qmllint_module, which runs qmllint --module on each of them (every exported type, its
#   properties and its methods must resolve);
# - qmllint_tests lints every tests/qml/tst_*.qml file.
# The first two run the build tool in this build tree, so they hold a lock and never run at the same time.
add_test(NAME qmllint_files COMMAND ${CMAKE_COMMAND} --build ${CMAKE_BINARY_DIR} --target all_qmllint)
add_test(NAME qmllint_modules COMMAND ${CMAKE_COMMAND} --build ${CMAKE_BINARY_DIR} --target all_qmllint_module)
set_tests_properties(qmllint_files qmllint_modules PROPERTIES RESOURCE_LOCK paperline_build_tree)
file(GLOB PAPERLINE_QML_TEST_FILES CONFIGURE_DEPENDS ${CMAKE_CURRENT_SOURCE_DIR}/qml/tst_*.qml)
if(NOT PAPERLINE_QML_TEST_FILES)
  message(FATAL_ERROR "no tests/qml/tst_*.qml files to lint")
endif()
add_test(NAME qmllint_tests
  COMMAND Qt6::qmllint --max-warnings 0 -I ${QT_QML_OUTPUT_DIRECTORY} -I ${PAPERLINE_BRIDGE_TOOLING_DIR}
          ${PAPERLINE_QML_TEST_FILES})
set_tests_properties(qmllint_files qmllint_modules qmllint_tests PROPERTIES LABELS lint)
# The exports_<target> tests of every executable are added at the end of the root CMakeLists.txt.
add_test(NAME qmltypes_fix_selftest COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/tests/fix-bridge-qmltypes.test.sh)
set_tests_properties(qmltypes_fix_selftest PROPERTIES LABELS lint)
