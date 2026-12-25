# SPDX-License-Identifier: AGPL-3.0-or-later
# NO_PROXY: the product HTTP client honours the system proxy (pl-sync http.rs), so a test's probe of a loopback port
# must not reach a proxy configured on the build host (E4 fix round 1, review M4). reqwest's matcher (hyper-util) lets
# "*" match host names only, never an IP address such as 127.0.0.1, so every address range is listed too (E16 fix
# round 1, review M7; scripts/test-gpu.sh sets the same for the gpu tests).
# QT_QPA_PLATFORMTHEME set but empty: Qt's default theme for the platform, whatever the developer's shell sets (G54 fix
# round 1, review M3; main.cpp takes it as the user's choice, so the app never asks for the portal theme either).
set(PAPERLINE_TEST_ENV "QT_QPA_PLATFORM=offscreen;QT_QPA_PLATFORMTHEME=;NO_PROXY=*,0.0.0.0/0,::/0;no_proxy=*,0.0.0.0/0,::/0")
add_subdirectory(qml/seams)

# paperline_qt_test(<name> [BENCH] [GPU]): a QTest executable from cpp/<name>.cpp, linked against the
# UI, with tests/support/test_main.h on its include path. BENCH: label bench, one iteration. GPU: label
# gpu; it draws real pixels only under scripts/test-gpu.sh and skips otherwise.
function(paperline_qt_test name)
  cmake_parse_arguments(T "BENCH;GPU" "" "" ${ARGN})
  qt_add_executable(${name} cpp/${name}.cpp)
  target_include_directories(${name} PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/support)
  target_link_libraries(${name} PRIVATE Qt::Test Qt::Quick Qt::Qml)
  target_compile_definitions(${name} PRIVATE PAPERLINE_SOURCE_DIR="${CMAKE_SOURCE_DIR}")
  paperline_link_ui(${name})
  set(args)
  set(labels)
  if(T_BENCH)
    set(args -iterations 1)
    list(APPEND labels bench)
  endif()
  if(T_GPU)
    list(APPEND labels gpu)
  endif()
  add_test(NAME ${name} COMMAND ${name} ${args})
  if(NOT T_GPU)
    set_tests_properties(${name} PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")
  endif()
  if(labels)
    set_tests_properties(${name} PROPERTIES LABELS "${labels}")
  endif()
endfunction()

qt_add_executable(tst_qml qml/tst_qml.cpp)
target_include_directories(tst_qml PRIVATE ${CMAKE_CURRENT_SOURCE_DIR}/support)
target_link_libraries(tst_qml PRIVATE Qt::QuickTest paperline_testseams paperline_testseamsplugin)
# The Cargo workspace version (root CMakeLists.txt); tst_main.qml compares AppInfo.version with it.
target_compile_definitions(tst_qml PRIVATE PAPERLINE_VERSION="${PAPERLINE_VERSION}")
paperline_link_ui(tst_qml)
add_test(NAME tst_qml COMMAND tst_qml -input ${CMAKE_CURRENT_SOURCE_DIR}/qml)
set_tests_properties(tst_qml PROPERTIES ENVIRONMENT "${PAPERLINE_TEST_ENV}")

paperline_qt_test(tst_pagecanvas)                 # M0; reworked by E11
paperline_qt_test(tst_pagecanvas_bench BENCH)     # M0; reworked by E11
paperline_qt_test(tst_singletons)                 # E1
paperline_qt_test(tst_bridgeinstances_bench BENCH) # E1
paperline_qt_test(tst_gpu_smoke GPU)              # E1
paperline_qt_test(tst_singleinstance)             # E1
# tst_singleinstance also runs the app itself (main.cpp's relaunch retry).
target_compile_definitions(tst_singleinstance PRIVATE PAPERLINE_APP_BINARY="$<TARGET_FILE:paperline>")
add_dependencies(tst_singleinstance paperline)
paperline_qt_test(tst_singleinstance_bench BENCH) # E1
paperline_qt_test(tst_thumbprovider)              # E5
paperline_qt_test(tst_thumbprovider_bench BENCH)  # E5
paperline_qt_test(tst_windows)                    # E10
# Two offscreen screens (1920x1080 primary, 1280x1024 to its right): restored geometry is fitted to them.
# ENVIRONMENT_MODIFICATION changes only QT_QPA_PLATFORM and keeps the shared PAPERLINE_TEST_ENV (sanctioned
# E10 touch, controller ruling 2026-12-11).
set_tests_properties(tst_windows PROPERTIES ENVIRONMENT_MODIFICATION
  "QT_QPA_PLATFORM=set:offscreen:configfile=${CMAKE_CURRENT_SOURCE_DIR}/cpp/tst_windows-screens.json")
paperline_qt_test(tst_windows_bench BENCH)        # E10
paperline_qt_test(tst_inkmaterial GPU)            # E11
paperline_qt_test(tst_inkmaterial_bench BENCH)    # E11
paperline_qt_test(tst_tilecache)                  # E11
paperline_qt_test(tst_tilecache_bench BENCH)      # E11
paperline_qt_test(tst_canvas_gpu GPU)             # E11
# tst_canvasrelease runs on the software scene graph, then with each render loop on Qt's RHI scene graph: QRhi's Null
# backend draws nothing and needs no GPU, so the threaded loop is covered wherever ctest runs; the _gpu_ ones use a
# real backend, under scripts/test-gpu.sh.
paperline_qt_test(tst_canvasrelease)              # G49
foreach(loop threaded basic)
  add_test(NAME tst_canvasrelease_${loop} COMMAND tst_canvasrelease)
  set_tests_properties(tst_canvasrelease_${loop} PROPERTIES ENVIRONMENT
    "${PAPERLINE_TEST_ENV};QT_QUICK_BACKEND=rhi;QSG_RHI_BACKEND=null;QSG_RENDER_LOOP=${loop}")
  add_test(NAME tst_canvasrelease_gpu_${loop} COMMAND tst_canvasrelease)
  set_tests_properties(tst_canvasrelease_gpu_${loop} PROPERTIES LABELS gpu ENVIRONMENT
    "PAPERLINE_GPU_TEST=1;QSG_RENDER_LOOP=${loop}")
endforeach()
paperline_qt_test(tst_textlayout)                 # E12
paperline_qt_test(tst_textlayout_bench BENCH)     # E12
paperline_qt_test(tst_canvasinput)                # E13
paperline_qt_test(tst_canvasinput_bench BENCH)    # E13
paperline_qt_test(tst_ui_goldens GPU)             # E16 (part 2)
# About 170 s on the build host when every scene passes (E16 fix round 1, review I4); a run that writes failure images
# takes longer. 900 s leaves a slower CI runner room and stops a hung scene well before ctest's 1,500 s default.
set_tests_properties(tst_ui_goldens PROPERTIES TIMEOUT 900)
paperline_qt_test(tst_accessibility)              # E16 (part 2)
paperline_qt_test(tst_portaltheme)                # G54
paperline_qt_test(tst_portaltheme_bench BENCH)    # G54
# tst_portaltheme reads Qt's platform theme (QPA, private headers only, as app/CMakeLists.txt does for paperline_ui; Qt's
# warning about private API is silenced for this one find_package) and plays a desktop portal on a private session bus
# (Qt D-Bus, which paperline_ui links too for its FileChooser check).
block(SCOPE_FOR VARIABLES)
  set(QT_NO_PRIVATE_MODULE_WARNING ON)
  find_package(Qt6 REQUIRED COMPONENTS GuiPrivate DBus)
endblock()
target_include_directories(tst_portaltheme PRIVATE $<TARGET_PROPERTY:Qt::GuiPrivate,INTERFACE_INCLUDE_DIRECTORIES>)
target_link_libraries(tst_portaltheme PRIVATE Qt::DBus)
# It also runs the app itself: main.cpp runs the guard (G54 fix round 1, review M2).
target_compile_definitions(tst_portaltheme PRIVATE PAPERLINE_APP_BINARY="$<TARGET_FILE:paperline>")
add_dependencies(tst_portaltheme paperline)
paperline_qt_test(tst_perfmarks GPU)              # F2a
paperline_qt_test(tst_perfmarks_bench BENCH)      # F2a
paperline_qt_test(tst_scenariofile)               # F2c
# tst_scenariofile also runs the app itself (a scenario run on a data root another instance holds).
target_compile_definitions(tst_scenariofile PRIVATE PAPERLINE_APP_BINARY="$<TARGET_FILE:paperline>")
add_dependencies(tst_scenariofile paperline)
# G93 (F2c re-review N4, N1): the app quits mid-scenario when its window is closed (main.cpp's abort path), and the rhi
# read before the library window went. The first closes the app's window as a window manager would, through libxcb
# (Qt's xcb platform needs the library; a distribution that ships its headers apart, such as Debian's libxcb1-dev, may
# lack them: then that slot is compiled out and skips, saying why); both skip unless drawn under scripts/test-gpu.sh, so
# they run again here with label gpu.
find_library(PAPERLINE_XCB_LIBRARY xcb)
find_path(PAPERLINE_XCB_INCLUDE_DIR xcb/xcb.h)
if(PAPERLINE_XCB_LIBRARY AND PAPERLINE_XCB_INCLUDE_DIR)
  target_include_directories(tst_scenariofile PRIVATE ${PAPERLINE_XCB_INCLUDE_DIR})
  target_link_libraries(tst_scenariofile PRIVATE ${PAPERLINE_XCB_LIBRARY})
  target_compile_definitions(tst_scenariofile PRIVATE PAPERLINE_HAVE_XCB=1)
else()
  message(STATUS "libxcb or its headers (xcb/xcb.h) not found: ctest scenario_quit_midway skips the app's abort path")
endif()
add_test(NAME scenario_quit_midway COMMAND tst_scenariofile anAppClosedMidScenarioWritesItsResultAndExits3
  theRhiIsKnownAfterTheLibraryWindowIsGone)
set_tests_properties(scenario_quit_midway PROPERTIES LABELS gpu TIMEOUT 180
  ENVIRONMENT "QT_QPA_PLATFORMTHEME=;NO_PROXY=*,0.0.0.0/0,::/0;no_proxy=*,0.0.0.0/0,::/0")
paperline_qt_test(tst_scenariofile_bench BENCH)   # F2c

# The app binary itself: loads Main, renders one frame offscreen and exits 0 (app/src/main.cpp --smoke). It fails when
# Main cannot be created, when Qt.application.version differs from AppInfo.version, or when anything logs a warning,
# critical or fatal message (QML or C++); QT_FORCE_STDERR_LOGGING keeps those messages in the output. --data-root keeps
# its settings, caches and logs in the build tree (and its keyring in memory); XDG_CACHE_HOME keeps Qt's own caches
# there too. QT_QPA_PLATFORMTHEME is set but empty, as in PAPERLINE_TEST_ENV.
# Scope: messages from argument parsing up to the first frame, plus the engine and window teardown. Warnings that only
# later timers, animations or input would trigger are out of scope, and so is QGuiApplication's own construction.
add_test(NAME app_smoke COMMAND paperline --smoke --data-root ${CMAKE_BINARY_DIR}/test-data/app_smoke)
set_tests_properties(app_smoke PROPERTIES
  ENVIRONMENT "QT_QPA_PLATFORM=offscreen;QT_QPA_PLATFORMTHEME=;QT_FORCE_STDERR_LOGGING=1;PAPERLINE_FONT_DIR=${PAPERLINE_FONT_BUILD_DIR};XDG_CACHE_HOME=${CMAKE_BINARY_DIR}/test-data/app_smoke-cache"
  TIMEOUT 60)
# Task F2c: the scenario driver end to end (tests/scenario/smoke.json: the first frame, a seam library, its rows, a /proc
# sample, an idle second, quit) in a private root, with app_smoke's environment but a real display: it draws real
# frames only under scripts/test-gpu.sh (label gpu). A plain ctest has no display, and a shell test cannot QSKIP: exit 77
# reports it skipped. The script gets the app and the scenario as $1 and $2 (a bracket argument: CMake expands nothing
# in it); on failure it prints result.json (counts and states only).
add_test(NAME scenario_smoke COMMAND sh -c [=[
[ -n "$DISPLAY$WAYLAND_DISPLAY" ] || exit 77
d=$(mktemp -d) || exit 1
dbus-run-session -- "$1" --data-root "$d/root" --scenario "$2" --scenario-out "$d" &&
  grep -q '"ok": *true' "$d/result.json" && grep -q '"m":"first_frame"' "$d/marks.jsonl"
rc=$?
[ "$rc" -eq 0 ] || cat "$d/result.json" 2>/dev/null
rm -rf "$d"
exit "$rc"
]=] scenario_smoke $<TARGET_FILE:paperline> ${CMAKE_CURRENT_SOURCE_DIR}/scenario/smoke.json)
set_tests_properties(scenario_smoke PROPERTIES LABELS gpu SKIP_RETURN_CODE 77 TIMEOUT 120
  ENVIRONMENT "QT_QPA_PLATFORMTHEME=;QT_FORCE_STDERR_LOGGING=1;PAPERLINE_FONT_DIR=${PAPERLINE_FONT_BUILD_DIR};XDG_CACHE_HOME=${CMAKE_BINARY_DIR}/test-data/scenario_smoke-cache;NO_PROXY=*,0.0.0.0/0,::/0;no_proxy=*,0.0.0.0/0,::/0")
# Task F2c (review I3): the committed scenarios over a seam library, each checked against its .expect file by
# tests/scenario/run.sh, as scenario_smoke runs (label gpu, exit 77 without a display): the library's ops (live-library),
# a document's ops against the real canvas (live-document) and open's fail-fast (live-open-fails, whose TIMEOUT is
# shorter than its open step's timeout).
foreach(scenario IN ITEMS live-library live-document live-open-fails)
  string(REPLACE "-" "_" scenario_test "scenario_${scenario}")
  add_test(NAME ${scenario_test} COMMAND bash ${CMAKE_CURRENT_SOURCE_DIR}/scenario/run.sh $<TARGET_FILE:paperline>
    ${CMAKE_CURRENT_SOURCE_DIR}/scenario/${scenario}.json ${CMAKE_CURRENT_SOURCE_DIR}/scenario/${scenario}.expect)
  set(scenario_timeout 300)
  if(scenario STREQUAL "live-open-fails")
    set(scenario_timeout 120)
  endif()
  set_tests_properties(${scenario_test} PROPERTIES LABELS gpu SKIP_RETURN_CODE 77 TIMEOUT ${scenario_timeout}
    ENVIRONMENT "QT_QPA_PLATFORMTHEME=;QT_FORCE_STDERR_LOGGING=1;PAPERLINE_FONT_DIR=${PAPERLINE_FONT_BUILD_DIR};XDG_CACHE_HOME=${CMAKE_BINARY_DIR}/test-data/${scenario_test}-cache;NO_PROXY=*,0.0.0.0/0,::/0;no_proxy=*,0.0.0.0/0,::/0")
endforeach()
add_test(NAME fonts_selftest COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/tests/fonts.test.sh)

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
# The exports_all test of every executable is added at the end of the root CMakeLists.txt.
add_test(NAME qmltypes_fix_selftest COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/tests/fix-bridge-qmltypes.test.sh)
set_tests_properties(qmltypes_fix_selftest PROPERTIES LABELS lint)
