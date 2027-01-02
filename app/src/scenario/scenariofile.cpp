// SPDX-License-Identifier: AGPL-3.0-or-later
#include "scenario/scenariofile.h"

#include <QtCore/QJsonArray>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonParseError>
#include <QtCore/QJsonValue>
#include <QtCore/QSet>
#include <QtCore/QStringList>
#include <QtCore/QUuid>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstdint>
#include <utility>

namespace paperline::scenario {
namespace {

struct OpInfo
{
    Op op;
    const char *name;
};

// In the order of `Op`.
constexpr std::array<OpInfo, 24> kOps = {{
    {Op::Pair, "pair"},
    {Op::WaitMirror, "wait_mirror"},
    {Op::WaitFirstFrame, "wait_first_frame"},
    {Op::WaitThumbs, "wait_thumbs"},
    {Op::WaitRows, "wait_rows"},
    {Op::SeamLibrary, "seam_library"},
    {Op::Open, "open"},
    {Op::OpenAll, "open_all"},
    {Op::WaitSharp, "wait_sharp"},
    {Op::PageTurns, "page_turns"},
    {Op::Jump, "jump"},
    {Op::Fling, "fling"},
    {Op::Zoom, "zoom"},
    {Op::Close, "close"},
    {Op::Export, "export"},
    {Op::ExportFirst, "export_first"},
    {Op::TabletBackup, "tablet_backup"},
    {Op::Find, "find"},
    {Op::SampleProc, "sample_proc"},
    {Op::Idle, "idle"},
    {Op::Minimise, "minimise"},
    {Op::Restore, "restore"},
    {Op::Unpair, "unpair"},
    {Op::Quit, "quit"},
}};

// The largest document seed a JSON number holds exactly (2^53).
constexpr double kMaxSeed = 9007199254740992.0;
// A value from the file that an error message repeats (an op, a format, a measure, a key) is cut
// here.
constexpr qsizetype kMaxEcho = 40;
constexpr int kDefaultTimeoutS = 30;
constexpr int kMaxTimeoutS = 86400;
constexpr int kMaxNameChars = 200;

enum class Kind : std::uint8_t { Integer, Number, Text, Boolean, Uuid, Uuids, EnvName, Choice };

// One field of an op: its type and limits (Integer and Number: lo..hi; Text: lo..hi characters;
// Uuids: lo..hi ids; Choice: one of `choices`, named `what` in the error).
struct Field
{
    QString name;
    Kind kind = Kind::Text;
    bool required = true;
    double lo = 0;
    double hi = 0;
    QStringList choices;
    QString what;
};

Field integer(const char *name, double lo, double hi, bool required = true)
{
    return {QString::fromLatin1(name), Kind::Integer, required, lo, hi, {}, {}};
}

Field number(const char *name, double lo, double hi)
{
    return {QString::fromLatin1(name), Kind::Number, true, lo, hi, {}, {}};
}

Field text(const char *name, double lo, double hi, bool required = true)
{
    return {QString::fromLatin1(name), Kind::Text, required, lo, hi, {}, {}};
}

Field boolean(const char *name, bool required = true)
{
    return {QString::fromLatin1(name), Kind::Boolean, required, 0, 0, {}, {}};
}

Field uuid(const char *name)
{
    return {QString::fromLatin1(name), Kind::Uuid, true, 0, 0, {}, {}};
}

Field uuids(const char *name, double lo, double hi)
{
    return {QString::fromLatin1(name), Kind::Uuids, true, lo, hi, {}, {}};
}

Field envName(const char *name)
{
    return {QString::fromLatin1(name), Kind::EnvName, true, 0, 0, {}, {}};
}

Field choice(const char *name, const char *what, QStringList choices, bool required = true)
{
    return {QString::fromLatin1(name), Kind::Choice, required, 0, 0, std::move(choices),
        QString::fromLatin1(what)};
}

QStringList exportFormats()
{
    return {QStringLiteral("pdf"), QStringLiteral("png"), QStringLiteral("svg"),
        QStringLiteral("rmdoc")};
}

// The fields of each op (the brief's op table, with the range checks of its Step 2).
QList<Field> fieldsOf(Op op)
{
    switch (op) {
    case Op::Pair:
        // report_account: result.json names the paired account (the dev-account check, F4).
        return {choice("kind", "server kind", {QStringLiteral("rmfakecloud")}),
            envName("server_env"), envName("code_env"), boolean("report_account", false)};
    case Op::WaitMirror:
        return {integer("expect_docs", 0, 1000000, false)};
    case Op::WaitRows:
        return {integer("min", 0, 1000000)};
    case Op::SeamLibrary:
        return {integer("seed", 0, kMaxSeed), integer("notebooks", 0, 10000),
            integer("pdfs", 0, 10000), integer("epubs", 0, 10000), integer("folders", 0, 10000)};
    case Op::Open:
        return {uuid("doc"),
            choice("expect", "expect",
                {QStringLiteral("ready"), QStringLiteral("needsPassword"),
                    QStringLiteral("epubPending")}),
            text("password", 1, 1024, false)};
    case Op::OpenAll:
        return {text("password", 1, 1024, false)};
    case Op::PageTurns:
        return {integer("count", 1, 10000), integer("interval_ms", 50, 60000)};
    case Op::Jump:
        return {integer("by", -100000, 100000)};
    case Op::Fling:
        return {integer("pixels", 1, 10000000), integer("duration_ms", 50, 60000)};
    case Op::Zoom:
        return {integer("to_percent", 25, 400), integer("duration_ms", 50, 60000)};
    case Op::Export:
        return {uuids("docs", 1, 10000), choice("format", "export format", exportFormats()),
            text("dest", 1, 4096), integer("dpi", 72, 1200)};
    case Op::ExportFirst:
        return {choice("format", "export format", exportFormats()), text("dest", 1, 4096),
            integer("dpi", 72, 1200),
            choice("kind", "kind",
                {QStringLiteral("notebook"), QStringLiteral("pdf"), QStringLiteral("epub")},
                false)};
    case Op::TabletBackup:
        return {text("address", 1, 255), envName("password_env"), text("dest", 1, 4096)};
    case Op::Find:
        return {text("text", 1, 1000), boolean("page_only")};
    case Op::SampleProc:
        return {text("label", 1, 64)};
    case Op::Idle:
        return {number("seconds", 0, 3600)};
    case Op::Unpair:
        return {boolean("delete_cache")};
    case Op::WaitFirstFrame:
    case Op::WaitThumbs:
    case Op::WaitSharp:
    case Op::Close:
    case Op::Minimise:
    case Op::Restore:
    case Op::Quit:
        return {};
    }
    return {};
}

QString echo(const QString &value)
{
    return QLatin1Char('"') + (value.size() > kMaxEcho ? value.left(kMaxEcho) + u'~' : value)
        + QLatin1Char('"');
}

QString range(double lo, double hi)
{
    return QString::number(static_cast<qint64>(lo)) + QStringLiteral("..")
        + QString::number(static_cast<qint64>(hi));
}

// A document id in its one text form (lowercase, hyphenated, no braces), as the library model's
// docId role and WindowManager hold it.
bool isDocId(const QString &id)
{
    const QUuid parsed = QUuid::fromString(QStringView(id));
    return !parsed.isNull() && parsed.toString(QUuid::WithoutBraces) == id;
}

// An environment variable name: a letter or '_', then letters, digits or '_', at most 128.
bool isEnvName(const QString &name)
{
    if (name.isEmpty() || name.size() > 128) {
        return false;
    }
    for (qsizetype i = 0; i < name.size(); ++i) {
        const QChar c = name.at(i);
        const bool letter = (c >= u'A' && c <= u'Z') || (c >= u'a' && c <= u'z') || c == u'_';
        const bool digit = c >= u'0' && c <= u'9';
        if (!letter && !(i > 0 && digit)) {
            return false;
        }
    }
    return true;
}

bool isWhole(const QJsonValue &v)
{
    if (!v.isDouble()) {
        return false;
    }
    const double d = v.toDouble();
    return std::isfinite(d) && std::floor(d) == d;
}

// "" when `value` is a valid `field`, else the reason.
QString check(const Field &field, const QJsonValue &value)
{
    const QString &name = field.name;
    switch (field.kind) {
    case Kind::Integer: {
        if (!isWhole(value)) {
            return name + QStringLiteral(" must be an integer");
        }
        const double d = value.toDouble();
        if (name == QLatin1String("by")) {
            if (d < field.lo || d > field.hi || d == 0) {
                return name + QStringLiteral(" must be ") + range(field.lo, field.hi)
                    + QStringLiteral(" and not 0");
            }
        } else if (d < field.lo || d > field.hi) {
            return name + QStringLiteral(" must be ") + range(field.lo, field.hi);
        }
        return {};
    }
    case Kind::Number: {
        if (!value.isDouble() || !std::isfinite(value.toDouble())) {
            return name + QStringLiteral(" must be a number");
        }
        const double d = value.toDouble();
        if (d < field.lo || d > field.hi) {
            return name + QStringLiteral(" must be ") + range(field.lo, field.hi);
        }
        return {};
    }
    case Kind::Text: {
        if (!value.isString()) {
            return name + QStringLiteral(" must be a string");
        }
        const auto size = static_cast<double>(value.toString().size());
        if (size < field.lo || size > field.hi) {
            return name + QStringLiteral(" must be ") + range(field.lo, field.hi)
                + QStringLiteral(" characters");
        }
        return {};
    }
    case Kind::Boolean:
        return value.isBool() ? QString() : name + QStringLiteral(" must be true or false");
    case Kind::Uuid:
        if (!value.isString()) {
            return name + QStringLiteral(" must be a string");
        }
        return isDocId(value.toString()) ? QString() : name + QStringLiteral(" is not a UUID");
    case Kind::Uuids: {
        if (!value.isArray()) {
            return name + QStringLiteral(" must be an array");
        }
        const QJsonArray ids = value.toArray();
        const auto count = static_cast<double>(ids.size());
        if (count < field.lo || count > field.hi) {
            return name + QStringLiteral(" must hold ") + range(field.lo, field.hi)
                + QStringLiteral(" document ids");
        }
        for (qsizetype i = 0; i < ids.size(); ++i) {
            if (!ids.at(i).isString() || !isDocId(ids.at(i).toString())) {
                return name + u'[' + QString::number(i) + QStringLiteral("] is not a UUID");
            }
        }
        return {};
    }
    case Kind::EnvName:
        if (!value.isString()) {
            return name + QStringLiteral(" must be a string");
        }
        return isEnvName(value.toString())
            ? QString()
            : name + QStringLiteral(" must name an environment variable");
    case Kind::Choice:
        if (!value.isString()) {
            return name + QStringLiteral(" must be a string");
        }
        return field.choices.contains(value.toString())
            ? QString()
            : QStringLiteral("unknown ") + field.what + u' ' + echo(value.toString());
    }
    return {};
}

std::optional<Op> opOf(const QString &name)
{
    for (const OpInfo &info : kOps) {
        if (name == QLatin1String(info.name)) {
            return info.op;
        }
    }
    return std::nullopt;
}

bool isMeasure(const QString &m)
{
    if (m.isEmpty()) {
        return true;
    }
    for (int i = 1; i <= 22; ++i) {
        if (m == QStringLiteral("P") + QString::number(i)) {
            return true;
        }
    }
    return false;
}

// Parses one step; "" with *step filled, or the reason.
QString parseStep(const QJsonValue &value, Step *step)
{
    if (!value.isObject()) {
        return QStringLiteral("not an object");
    }
    const QJsonObject object = value.toObject();
    if (!object.contains(QLatin1String("op"))) {
        return QStringLiteral("no op");
    }
    const QJsonValue opValue = object.value(QLatin1String("op"));
    if (!opValue.isString()) {
        return QStringLiteral("op must be a string");
    }
    const QString name = opValue.toString();
    const std::optional<Op> op = opOf(name);
    if (!op) {
        return QStringLiteral("unknown op ") + echo(name);
    }
    const QList<Field> fields = fieldsOf(*op);
    QSet<QString> known
        = {QStringLiteral("op"), QStringLiteral("measure"), QStringLiteral("timeout_s")};
    for (const Field &field : fields) {
        known.insert(field.name);
    }
    const QStringList keys = object.keys();
    for (const QString &key : keys) {
        if (!known.contains(key)) {
            return QStringLiteral("unknown field ") + echo(key);
        }
    }
    QString measure;
    if (object.contains(QLatin1String("measure"))) {
        const QJsonValue m = object.value(QLatin1String("measure"));
        if (!m.isString()) {
            return QStringLiteral("measure must be a string");
        }
        if (!isMeasure(m.toString())) {
            return QStringLiteral("unknown measure ") + echo(m.toString());
        }
        measure = m.toString();
    }
    int timeoutS = kDefaultTimeoutS;
    if (object.contains(QLatin1String("timeout_s"))) {
        const QJsonValue t = object.value(QLatin1String("timeout_s"));
        if (!isWhole(t) || t.toDouble() < 1 || t.toDouble() > kMaxTimeoutS) {
            return QStringLiteral("timeout_s must be 1..") + QString::number(kMaxTimeoutS);
        }
        timeoutS = static_cast<int>(t.toDouble());
    }
    for (const Field &field : fields) {
        if (!object.contains(field.name)) {
            if (field.required) {
                return name + QStringLiteral(" needs ") + field.name;
            }
            continue;
        }
        const QString reason = check(field, object.value(field.name));
        if (!reason.isEmpty()) {
            return reason;
        }
    }
    step->op = *op;
    step->opName = name;
    step->measure = std::move(measure);
    step->timeoutMs = timeoutS * 1000;
    step->fields = object;
    return {};
}

} // namespace

std::optional<ScenarioFile> parseScenario(const QByteArray &json, QString *error)
{
    const auto refuse = [error](const QString &reason) {
        if (error != nullptr) {
            *error = reason;
        }
        return std::nullopt;
    };
    if (json.size() > kMaxFileBytes) {
        return refuse(QStringLiteral("larger than ") + QString::number(kMaxFileBytes)
            + QStringLiteral(" bytes"));
    }
    QJsonParseError parseError{};
    const QJsonDocument doc = QJsonDocument::fromJson(json, &parseError);
    if (parseError.error != QJsonParseError::NoError) {
        return refuse(QStringLiteral("not JSON: ") + parseError.errorString()
            + QStringLiteral(" at offset ") + QString::number(parseError.offset));
    }
    if (!doc.isObject()) {
        return refuse(QStringLiteral("not a JSON object"));
    }
    const QJsonObject root = doc.object();
    const QJsonValue schema = root.value(QLatin1String("schema"));
    if (!isWhole(schema) || schema.toDouble() != 1) {
        return refuse(QStringLiteral("schema must be 1"));
    }
    const QJsonValue name = root.value(QLatin1String("name"));
    if (!name.isString()) {
        return refuse(QStringLiteral("name must be a string"));
    }
    if (name.toString().size() > kMaxNameChars) {
        return refuse(QStringLiteral("name must be at most ") + QString::number(kMaxNameChars)
            + QStringLiteral(" characters"));
    }
    const QJsonValue steps = root.value(QLatin1String("steps"));
    if (!steps.isArray()) {
        return refuse(QStringLiteral("steps must be an array"));
    }
    const QStringList keys = root.keys();
    for (const QString &key : keys) {
        if (key != QLatin1String("schema") && key != QLatin1String("name")
            && key != QLatin1String("steps")) {
            return refuse(QStringLiteral("unknown key ") + echo(key));
        }
    }
    const QJsonArray list = steps.toArray();
    if (list.size() > kMaxSteps) {
        return refuse(
            QStringLiteral("more than ") + QString::number(kMaxSteps) + QStringLiteral(" steps"));
    }
    ScenarioFile out;
    out.name = name.toString();
    out.steps.reserve(list.size());
    for (qsizetype i = 0; i < list.size(); ++i) {
        Step step;
        const QString reason = parseStep(list.at(i), &step);
        if (!reason.isEmpty()) {
            return refuse(
                QStringLiteral("step ") + QString::number(i) + QStringLiteral(": ") + reason);
        }
        out.steps.append(std::move(step));
    }
    return out;
}

const char *opName(Op op)
{
    for (const OpInfo &info : kOps) {
        if (info.op == op) {
            return info.name;
        }
    }
    return "";
}

qint64 stepBudgetMs(const Step &step)
{
    const qint64 timeout = step.timeoutMs;
    const QJsonObject &f = step.fields;
    const auto field = [&f](const char *name) { return f.value(QLatin1String(name)).toInteger(); };
    switch (step.op) {
    case Op::Idle:
        return std::max<qint64>(
            timeout, std::llround(f.value(QLatin1String("seconds")).toDouble() * 1000.0) + 1000);
    case Op::PageTurns:
        // Each turn has twice its interval to arrive (the brief's per-turn timeout).
        return std::max<qint64>(timeout, field("count") * 2 * field("interval_ms") + 1000);
    case Op::Fling:
    case Op::Zoom:
        // A gesture ends within its duration and 2 s (inputsynth.h).
        return std::max<qint64>(timeout, field("duration_ms") + 3000);
    case Op::OpenAll:
        // One open and one close; ScenarioRunner adds the rest once it knows the documents.
        return 2 * timeout;
    default:
        return timeout;
    }
}

bool reportsAccount(const ScenarioFile &scenario)
{
    return std::any_of(scenario.steps.cbegin(), scenario.steps.cend(), [](const Step &step) {
        return step.op == Op::Pair && step.fields.value(QLatin1String("report_account")).toBool();
    });
}

} // namespace paperline::scenario
