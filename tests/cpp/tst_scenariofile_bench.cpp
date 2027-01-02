// SPDX-License-Identifier: AGPL-3.0-or-later
// One QBENCHMARK slot each for the scenario file's functions (Task F2c), each asserting its result:
// parseScenario on F2b's `interact` scenario (the longest file a measurement run reads) and opName;
// and for the runner's G93 helpers: sharpFrameOf and findBaseline.
#include "scenario/scenariofile.h"
#include "scenario/scenariorunner.h"

#include <QtTest/QTest>

#include <optional>

#include "test_main.h"

namespace {

// ReferenceLibrary::scenarios() for the small library, written by
// `gen_library <dir> --shape small --scenarios-only` (scenarios/interact.json), one step per line.
const char kInteract[] = R"json({"schema": 1, "name": "interact", "steps": [
  {"op":"wait_first_frame","timeout_s":30},
  {"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"ready","timeout_s":30,"measure":"P3"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P3"},
  {"op":"close"},
  {"op":"open","doc":"24677fe4-1a30-479a-bb98-12aa440e6607","expect":"ready","timeout_s":30,"measure":"P4"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P4"},
  {"op":"page_turns","count":10,"interval_ms":700,"measure":"P5"},
  {"op":"jump","by":50,"timeout_s":10,"measure":"P6"},
  {"op":"jump","by":50,"timeout_s":10,"measure":"P6"},
  {"op":"jump","by":50,"timeout_s":10,"measure":"P6"},
  {"op":"fling","pixels":24000,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":25,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":400,"duration_ms":2500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":100,"duration_ms":800},
  {"op":"close"},
  {"op":"open","doc":"6aa9d614-35db-463e-9241-19f8f5acc27a","expect":"ready","timeout_s":30},
  {"op":"wait_sharp","timeout_s":10},
  {"op":"fling","pixels":24000,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":25,"duration_ms":1500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":400,"duration_ms":2500,"measure":"P7"},
  {"op":"wait_sharp","timeout_s":10,"measure":"P8"},
  {"op":"zoom","to_percent":100,"duration_ms":800},
  {"op":"close"},
  {"op":"quit"}
]})json";

} // namespace

using paperline::scenario::Op;

class BenchScenarioFile : public QObject
{
    Q_OBJECT

private slots:
    void bench_parseScenario()
    {
        const QByteArray json(kInteract);
        QString error;
        std::optional<paperline::scenario::ScenarioFile> parsed;
        QBENCHMARK {
            parsed = paperline::scenario::parseScenario(json, &error);
        }
        QVERIFY2(parsed.has_value(), qPrintable(error));
        QCOMPARE(parsed->steps.size(), 29);
        QCOMPARE(parsed->steps.at(10).op, Op::Fling);
    }

    void bench_opName()
    {
        const char *name = nullptr;
        QBENCHMARK {
            name = paperline::scenario::opName(Op::WaitFirstFrame);
        }
        QCOMPARE(QByteArray(name), QByteArrayLiteral("wait_first_frame"));
    }

    void bench_sharpFrameOf()
    {
        const paperline::scenario::MarkTime late{true, 10'003'000'000, 4};
        bool counts = true;
        QBENCHMARK {
            counts = paperline::scenario::sharpFrameOf(late, 10'000'000'000, 5);
        }
        QVERIFY(!counts); // a late sharp frame of the page before
    }

    void bench_findBaseline()
    {
        // The session's find properties, as dynamic properties; nothing queued for it.
        QObject session;
        session.setProperty("findCount", 7);
        session.setProperty("findIndex", 2);
        session.setProperty("findScanning", QString());
        std::optional<paperline::scenario::FindProgress> before;
        QBENCHMARK {
            before = paperline::scenario::findBaseline(&session);
        }
        QVERIFY(before.has_value());
        QCOMPARE(before->countBefore, 7);
        QCOMPARE(before->indexBefore, 2);
    }
};

PAPERLINE_TEST_MAIN_WITH(BenchScenarioFile, false)
#include "tst_scenariofile_bench.moc"
