# SPDX-License-Identifier: AGPL-3.0-or-later
cmake_minimum_required(VERSION 3.28)
project(Paperline VERSION 0.0.0 DESCRIPTION "Linux-native reMarkable client" LANGUAGES CXX)

set(CMAKE_CXX_STANDARD 20)
set(CMAKE_CXX_STANDARD_REQUIRED ON)
set(CMAKE_CXX_EXTENSIONS OFF)
set(CMAKE_EXPORT_COMPILE_COMMANDS ON)

option(PAPERLINE_SANITIZE "Build the C++ side with ASan and UBSan" OFF)
if(PAPERLINE_SANITIZE)
  if(NOT CMAKE_CXX_COMPILER_ID MATCHES "GNU|Clang")
    message(FATAL_ERROR "PAPERLINE_SANITIZE needs GCC or Clang, found ${CMAKE_CXX_COMPILER_ID}")
  endif()
  set(PAPERLINE_SANITIZE_FLAGS -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer)
  add_compile_options(${PAPERLINE_SANITIZE_FLAGS})
  add_link_options(-fsanitize=address,undefined)
endif()

option(PAPERLINE_TEST_SEAMS "Build pl_bridge with the C++/QML test seams (feature test-seams)" ON)
set(PAPERLINE_PROFILING OFF CACHE STRING "Tracy profiling: OFF, tsc or fallback")
set_property(CACHE PAPERLINE_PROFILING PROPERTY STRINGS OFF tsc fallback)

# No Network module: the app holds no network class (readonly-gate rule app-network); the
# single-instance guard (app/src/singleinstance.cpp) uses a plain AF_UNIX socket.
find_package(Qt6 6.12 REQUIRED COMPONENTS Core Gui Qml Quick QuickControls2 QuickTest ShaderTools Svg Test)
qt_standard_project_setup(REQUIRES 6.12)
# QML modules land in <build dir>/qml/<URI path>, which qmllint and the QML engine expect.
set(QT_QML_OUTPUT_DIRECTORY ${CMAKE_BINARY_DIR}/qml)

include(FetchContent)
# Corrosion pinned here; OVERRIDE_FIND_PACKAGE makes cxx-qt-cmake's find_package(Corrosion) use it.
FetchContent_Declare(Corrosion
  GIT_REPOSITORY https://github.com/corrosion-rs/corrosion.git
  GIT_TAG 1499b14e4906a2890f5cee1547c8848db261753d # v0.6.1
  OVERRIDE_FIND_PACKAGE)
FetchContent_Declare(CxxQt
  GIT_REPOSITORY https://github.com/KDAB/cxx-qt-cmake.git
  GIT_TAG 64e63f560737b3b7f85ef8267c5918e4b8176d5a # 0.10.0
)
FetchContent_MakeAvailable(Corrosion CxxQt)

# The bridge's cargo features: the test seams (development builds; packaging turns them off) and Tracy.
set(PAPERLINE_BRIDGE_FEATURES "")
if(PAPERLINE_TEST_SEAMS)
  list(APPEND PAPERLINE_BRIDGE_FEATURES test-seams)
endif()
if(PAPERLINE_PROFILING STREQUAL "tsc")
  list(APPEND PAPERLINE_BRIDGE_FEATURES profiling)
elseif(PAPERLINE_PROFILING STREQUAL "fallback")
  list(APPEND PAPERLINE_BRIDGE_FEATURES profiling profiling-vm)
elseif(NOT PAPERLINE_PROFILING STREQUAL "OFF")
  message(FATAL_ERROR "PAPERLINE_PROFILING must be OFF, tsc or fallback, not '${PAPERLINE_PROFILING}'")
endif()
# CRATE_TYPES and FEATURES are Corrosion options; cxx_qt_import_crate forwards every argument it does not parse.
cxx_qt_import_crate(MANIFEST_PATH Cargo.toml CRATES pl_bridge LOCKED CRATE_TYPES staticlib
  FEATURES ${PAPERLINE_BRIDGE_FEATURES} QT_MODULES Qt::Core Qt::Qml)
# The commit shown in About (SET-05): a configure-time value, so reconfigure to refresh it.
execute_process(COMMAND git -C ${CMAKE_SOURCE_DIR} rev-parse --short=12 HEAD
  OUTPUT_VARIABLE PAPERLINE_COMMIT OUTPUT_STRIP_TRAILING_WHITESPACE ERROR_QUIET)
if(NOT PAPERLINE_COMMIT)
  set(PAPERLINE_COMMIT unknown)
endif()
corrosion_set_env_vars(pl_bridge "PAPERLINE_COMMIT=${PAPERLINE_COMMIT}")
# The bridge staticlib carries MuPDF and the C libraries MuPDF vendors (FreeType, zlib, libjpeg, jbig2dec). Without
# this option the linker exports every one of their symbols that a system library references, and at run time
# libQt6Gui, libfontconfig, libharfbuzz, libfreetype itself, libpng and libQt6Core bind to MuPDF's copies instead of
# /usr/lib. --exclude-libs keeps all of that archive's symbols out of the dynamic symbol table; MuPDF still calls its
# own copies, and the system libraries call theirs. An interface option of pl_bridge, so every executable that links
# the archive (directly or through paperline_ui) gets it; the exports_all test at the end of this file checks it.
target_link_options(pl_bridge INTERFACE "LINKER:--exclude-libs,$<TARGET_FILE_NAME:pl_bridge-static>")
if(PAPERLINE_SANITIZE)
  # The bridge C++ (cxx-qt glue, moc output, cxx and cxx-qt-lib, the QML plugin) and the C of every -sys crate
  # (MuPDF through mupdf-sys) are compiled by the cc crate inside cargo, which ignores CMake's compile options and
  # takes extra flags from the environment. mupdf-sys hands cc's C flags to MuPDF's make as XCFLAGS. The
  # target-suffixed variables add to any CFLAGS/CXXFLAGS in the shell instead of replacing them; -Wall -Wextra keeps
  # the warnings cc enables by default only while no *FLAGS variable is set. Never RUSTFLAGS: Rust stays uninstrumented.
  list(JOIN PAPERLINE_SANITIZE_FLAGS " " PAPERLINE_SANITIZE_CXXFLAGS)
  if(NOT Rust_CARGO_TARGET_CACHED)
    message(FATAL_ERROR "PAPERLINE_SANITIZE: Corrosion did not set Rust_CARGO_TARGET_CACHED")
  endif()
  string(REPLACE "-" "_" PAPERLINE_CARGO_TARGET_VAR "${Rust_CARGO_TARGET_CACHED}")
  # -fno-sanitize=null for the C only: MuPDF's drop functions take a possibly-null pointer and pass the address of
  # one of its members to fz_drop_imp, which checks for null (fz_drop_font: fz_drop_imp(ctx, font, &font->refs)).
  # UBSan reports that address computation as "member access within null pointer", and with
  # -fno-sanitize-recover=all every process that drops a MuPDF context aborts at exit (fz_drop_font_context drops
  # the unused base14 slots). The idiom runs through MuPDF's fz_drop_* functions.
  # -fno-sanitize=alignment for the C only: a display list stores packed paths at the 4-byte alignment of its nodes,
  # and MuPDF reads their flag and refcount bytes through an `fz_path *`, whose type needs 8-byte alignment
  # (fz_keep_path, path.c, reached from list-device.c when a recorded page is replayed: thumbnails, export).
  # -fno-sanitize=shift-base for the C only: MuPDF's AES key schedule shifts table bytes promoted to `int` left by
  # 24 (`FSb[...] << 24`, crypt-aes.c fz_aes_setkey_enc, reached when an encrypted PDF is opened) and stores the
  # result in a 32-bit word; UBSan reports the signed overflow. Shift exponents stay checked (shift-exponent).
  # ASan and every other UBSan check stay on for the C, and the C++ keeps all three checks.
  corrosion_set_env_vars(pl_bridge
    "CXXFLAGS_${PAPERLINE_CARGO_TARGET_VAR}=-Wall -Wextra ${PAPERLINE_SANITIZE_CXXFLAGS}"
    "CFLAGS_${PAPERLINE_CARGO_TARGET_VAR}=${PAPERLINE_SANITIZE_CXXFLAGS} -fno-sanitize=null -fno-sanitize=alignment -fno-sanitize=shift-base")
endif()
cxx_qt_import_qml_module(paperline_bridge_qml URI Paperline.Bridge SOURCE_CRATE pl_bridge)
# The QML import root of the cxx-qt modules (Paperline.Bridge), from the export directory cxx_qt_import_crate chose.
get_target_property(PAPERLINE_CXXQT_EXPORT_DIR pl_bridge CXX_QT_EXPORT_DIR)
if(NOT PAPERLINE_CXXQT_EXPORT_DIR)
  message(FATAL_ERROR "pl_bridge has no CXX_QT_EXPORT_DIR property; cxx_qt_import_crate sets it")
endif()
cmake_path(APPEND PAPERLINE_CXXQT_EXPORT_DIR qml_modules OUTPUT_VARIABLE PAPERLINE_CXXQT_QML_IMPORT_DIR)
# QML tooling reads a rewritten copy of the Paperline.Bridge module (scripts/fix-bridge-qmltypes.sh, Task E1):
# Qt value types lint as QML builtins and the InstanceSingleton aliases resolve to their Qt bases. The
# runtime uses the static plugin, never this directory. Every qmllint and qmlcachegen import path below
# names PAPERLINE_BRIDGE_TOOLING_DIR instead of PAPERLINE_CXXQT_QML_IMPORT_DIR.
set(PAPERLINE_BRIDGE_TOOLING_DIR ${CMAKE_BINARY_DIR}/qml-tooling)
set(PAPERLINE_BRIDGE_MODULE_SRC ${PAPERLINE_CXXQT_QML_IMPORT_DIR}/Paperline/Bridge)
set(PAPERLINE_BRIDGE_MODULE_DST ${PAPERLINE_BRIDGE_TOOLING_DIR}/Paperline/Bridge)
add_custom_target(paperline_bridge_tooling ALL
  COMMAND ${CMAKE_COMMAND} -E make_directory ${PAPERLINE_BRIDGE_MODULE_DST}
  COMMAND ${CMAKE_COMMAND} -E copy_if_different ${PAPERLINE_BRIDGE_MODULE_SRC}/qmldir ${PAPERLINE_BRIDGE_MODULE_DST}/qmldir
  COMMAND bash ${CMAKE_SOURCE_DIR}/scripts/fix-bridge-qmltypes.sh
          ${PAPERLINE_BRIDGE_MODULE_SRC}/plugin.qmltypes ${PAPERLINE_BRIDGE_MODULE_DST}/plugin.qmltypes
  BYPRODUCTS ${PAPERLINE_BRIDGE_MODULE_DST}/qmldir ${PAPERLINE_BRIDGE_MODULE_DST}/plugin.qmltypes
  COMMENT "Paperline.Bridge qmltypes for QML tooling"
  VERBATIM)
# The cargo build that writes plugin.qmltypes (Corrosion names it cargo-build_<crate>).
add_dependencies(paperline_bridge_tooling cargo-build_pl_bridge)

# One version: the Cargo workspace's. AppInfo.version is pl_bridge's CARGO_PKG_VERSION (version.workspace = true), so
# project(VERSION) must equal it; the app and tst_qml receive it as PAPERLINE_VERSION. Editing either manifest re-runs
# this check on the next build.
set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS
  ${CMAKE_SOURCE_DIR}/Cargo.toml ${CMAKE_SOURCE_DIR}/crates/pl_bridge/Cargo.toml)
execute_process(
  COMMAND "${Rust_CARGO_CACHED}" metadata --format-version 1 --no-deps --locked --offline
          --manifest-path "${CMAKE_CURRENT_SOURCE_DIR}/Cargo.toml"
  OUTPUT_VARIABLE PAPERLINE_CARGO_METADATA
  ERROR_VARIABLE PAPERLINE_CARGO_METADATA_ERROR
  RESULT_VARIABLE PAPERLINE_CARGO_METADATA_RESULT)
if(NOT PAPERLINE_CARGO_METADATA_RESULT EQUAL 0)
  message(FATAL_ERROR "cargo metadata failed (${PAPERLINE_CARGO_METADATA_RESULT}): ${PAPERLINE_CARGO_METADATA_ERROR}")
endif()
set(PAPERLINE_VERSION "")
string(JSON PAPERLINE_CARGO_PACKAGE_COUNT LENGTH "${PAPERLINE_CARGO_METADATA}" packages)
math(EXPR PAPERLINE_CARGO_LAST_PACKAGE "${PAPERLINE_CARGO_PACKAGE_COUNT} - 1")
foreach(index RANGE ${PAPERLINE_CARGO_LAST_PACKAGE})
  string(JSON package_name GET "${PAPERLINE_CARGO_METADATA}" packages ${index} name)
  if(package_name STREQUAL "pl_bridge")
    string(JSON PAPERLINE_VERSION GET "${PAPERLINE_CARGO_METADATA}" packages ${index} version)
  endif()
endforeach()
if(NOT PAPERLINE_VERSION STREQUAL PROJECT_VERSION)
  message(FATAL_ERROR "project(VERSION ${PROJECT_VERSION}) differs from the Cargo workspace version "
    "'${PAPERLINE_VERSION}' ([workspace.package] in Cargo.toml); keep the two equal")
endif()

# The app and test C++ (not the generated bridge, which pl_bridge's cc build already compiles with
# -Wall -Wextra) builds with -Wall -Wextra and no warning.
add_compile_options($<$<COMPILE_LANGUAGE:CXX>:-Wall> $<$<COMPILE_LANGUAGE:CXX>:-Wextra>)
# The bundled fonts next to the build (app/CMakeLists.txt copies them; main.cpp and the tests load them).
set(PAPERLINE_FONT_BUILD_DIR ${CMAKE_BINARY_DIR}/share/paperline/fonts)
add_subdirectory(app)

include(CTest)
if(BUILD_TESTING AND NOT PAPERLINE_TEST_SEAMS)
  message(FATAL_ERROR "PAPERLINE_TEST_SEAMS=OFF (a release build) needs BUILD_TESTING=OFF: the C++ and QML tests "
    "start the core through the test seams and need the fonts of the build tree")
endif()
if(BUILD_TESTING)
  add_subdirectory(tests)
endif()

# Every executable target in the build (each directory's BUILDSYSTEM_TARGETS, walked from here), plus the ones
# paperline_link_ui registered: none may export a symbol of MuPDF's vendored libraries (tests/check-exports.sh says
# what is checked). The walk also catches a future executable that links the bridge without the helper. Keep last.
function(paperline_collect_executables dir out)
  set(found "")
  get_property(targets DIRECTORY "${dir}" PROPERTY BUILDSYSTEM_TARGETS)
  foreach(target IN LISTS targets)
    get_target_property(type ${target} TYPE)
    if(type STREQUAL "EXECUTABLE")
      list(APPEND found ${target})
    endif()
  endforeach()
  get_property(subdirs DIRECTORY "${dir}" PROPERTY SUBDIRECTORIES)
  foreach(subdir IN LISTS subdirs)
    paperline_collect_executables("${subdir}" below)
    list(APPEND found ${below})
  endforeach()
  set(${out} ${found} PARENT_SCOPE)
endfunction()
if(BUILD_TESTING)
  paperline_collect_executables("${CMAKE_SOURCE_DIR}" PAPERLINE_EXECUTABLES)
  get_property(PAPERLINE_BRIDGE_EXECUTABLES GLOBAL PROPERTY PAPERLINE_BRIDGE_EXECUTABLES)
  list(APPEND PAPERLINE_EXECUTABLES ${PAPERLINE_BRIDGE_EXECUTABLES})
  list(REMOVE_DUPLICATES PAPERLINE_EXECUTABLES)
  if(NOT PAPERLINE_BRIDGE_EXECUTABLES OR NOT CMAKE_NM)
    message(FATAL_ERROR "exports checks: no executable registered by paperline_link_ui, or CMAKE_NM is not set")
  endif()
  # One test for every executable: the bridge archive is read once (it is large; tests/check-exports.sh).
  set(PAPERLINE_EXECUTABLE_FILES "")
  foreach(target IN LISTS PAPERLINE_EXECUTABLES)
    list(APPEND PAPERLINE_EXECUTABLE_FILES $<TARGET_FILE:${target}>)
  endforeach()
  add_test(NAME exports_all
    COMMAND bash ${CMAKE_SOURCE_DIR}/tests/check-exports.sh ${CMAKE_NM} $<TARGET_FILE:pl_bridge-static>
            ${PAPERLINE_EXECUTABLE_FILES})
endif()
