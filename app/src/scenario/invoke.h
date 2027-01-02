// SPDX-License-Identifier: AGPL-3.0-or-later
// How the scenario driver (Task F2c; test-seams builds only) calls the bridge objects: by their
// QML-visible method names (contract C7), with the overload whose parameter types are exactly the
// arguments' types, on this thread.
#pragma once

#include <QtCore/QByteArray>
#include <QtCore/QMetaMethod>
#include <QtCore/QMetaObject>
#include <QtCore/QMetaType>
#include <QtCore/QObject>
#include <QtCore/QString>

#include <array>
#include <cstddef>

namespace paperline::scenario {

// The class name without its namespaces ("paperline::bridge::DocumentSession" ->
// "DocumentSession").
inline QString shortClassName(const QObject *object)
{
    const QByteArray name(object->metaObject()->className());
    const qsizetype colon = name.lastIndexOf("::");
    return QString::fromLatin1(colon < 0 ? name : name.mid(colon + 2));
}

// Calls `object`'s invokable or slot `name` with `arguments` (plain values: QString, bool, int,
// QStringList, QVariant, QVariantList, ...) directly, on this thread. The method called is the one
// with that name whose parameter types are exactly the arguments' types; a signal is never called.
// Returns "" when it ran, else why not, for a step's error: "<Class>.<name> is missing" (no method
// of that name), "<Class>.<name> takes other arguments" (none of that name has these parameter
// types),
// "<Class>.<name> failed" (Qt refused the call) or "no object for <name>".
template <typename... Args>
QString invoke(QObject *object, const char *name, const Args &...arguments)
{
    if (object == nullptr) {
        return QStringLiteral("no object for ") + QString::fromLatin1(name);
    }
    const std::array<QMetaType, sizeof...(Args)> types = {QMetaType::fromType<Args>()...};
    const QString what = shortClassName(object) + u'.' + QString::fromLatin1(name);
    const QMetaObject *meta = object->metaObject();
    bool named = false;
    for (int i = 0; i < meta->methodCount(); ++i) {
        const QMetaMethod method = meta->method(i);
        if (method.methodType() == QMetaMethod::Signal || method.name() != name) {
            continue;
        }
        named = true;
        if (method.parameterCount() != static_cast<int>(types.size())) {
            continue;
        }
        bool same = true;
        for (std::size_t p = 0; p < types.size(); ++p) {
            same = same && method.parameterMetaType(static_cast<int>(p)) == types.at(p);
        }
        if (!same) {
            continue;
        }
        return method.invoke(object, Qt::DirectConnection, arguments...)
            ? QString()
            : what + QStringLiteral(" failed");
    }
    return what
        + (named ? QStringLiteral(" takes other arguments") : QStringLiteral(" is missing"));
}

} // namespace paperline::scenario
