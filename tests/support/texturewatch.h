// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QHash>
#include <QtCore/QList>
#include <QtCore/QMutex>
#include <QtCore/QObject>
#include <QtCore/QThread>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGImageNode>
#include <QtQuick/QSGNode>
#include <QtQuick/QSGTexture>
#include <QtQuick/QSGTextureMaterial>

#include <algorithm>
#include <utility>

// Follows the textures a PageCanvas draws (tiles and images) and the nodes that draw them until
// they die, on whichever thread that is. A texture has to outlive every node that points at it and
// to die on the thread that renders.
//
// The test's canvas hands follow() every tree its updatePaintNode returns, so a texture first drawn
// in a frame is followed from that frame on. Declare the watch before the windows: it has to
// outlive their nodes.
class TextureWatch
{
public:
    TextureWatch() = default;
    TextureWatch(const TextureWatch &) = delete;
    TextureWatch &operator=(const TextureWatch &) = delete;

    // On the thread that renders, inside updatePaintNode.
    void follow(QSGNode *root)
    {
        QList<QSGNode *> drawing;
        collect(root, drawing);
        const QMutexLocker lock(&m_mutex);
        m_renderThread = QThread::currentThread();
        for (QSGNode *node : std::as_const(drawing)) {
            if (!m_nodes.contains(node)) {
                m_nodes.insert(node, false);
                node->appendChildNode(new Probe(this, node)); // dies with the node
            }
            QSGTexture *texture = textureOf(node);
            if (!m_textures.contains(texture)) {
                m_textures.insert(texture, {QThread::currentThread(), false});
                QObject::connect(
                    texture, &QObject::destroyed, &m_scope,
                    [this](QObject *dying) { textureGone(dying); }, Qt::DirectConnection);
            }
        }
    }

    // Marks the nodes alive now and the textures they point at, and nothing else.
    void mark()
    {
        const QMutexLocker lock(&m_mutex);
        for (Texture &texture : m_textures) {
            texture.marked = false;
        }
        for (auto it = m_nodes.begin(); it != m_nodes.end(); ++it) {
            it.value() = true;
            const auto texture = m_textures.find(textureOf(it.key()));
            if (texture != m_textures.end()) {
                texture->marked = true;
            }
        }
    }
    // The marked ones that are still alive.
    int markedNodes() const
    {
        const QMutexLocker lock(&m_mutex);
        return int(std::count(m_nodes.cbegin(), m_nodes.cend(), true));
    }
    int markedTextures() const
    {
        const QMutexLocker lock(&m_mutex);
        return int(std::count_if(m_textures.cbegin(), m_textures.cend(),
            [](const Texture &texture) { return texture.marked; }));
    }

    // How many nodes pointed at a texture when it was destroyed, over the watch's life.
    int dangling() const
    {
        const QMutexLocker lock(&m_mutex);
        return m_dangling;
    }
    // How many textures were destroyed on another thread than the one that drew them.
    int offThread() const
    {
        const QMutexLocker lock(&m_mutex);
        return m_offThread;
    }
    // The thread follow() last ran on.
    const QThread *renderThread() const
    {
        const QMutexLocker lock(&m_mutex);
        return m_renderThread;
    }

private:
    struct Texture
    {
        const QThread *thread = nullptr; // drew it first
        bool marked = false;
    };
    // A child of a node that draws a texture: the node's destructor deletes it.
    class Probe : public QSGNode
    {
    public:
        Probe(TextureWatch *watch, QSGNode *node)
            : m_watch(watch)
            , m_node(node)
        {
        }
        ~Probe() override
        {
            const QMutexLocker lock(&m_watch->m_mutex);
            m_watch->m_nodes.remove(m_node);
        }

    private:
        TextureWatch *m_watch;
        QSGNode *m_node;
    };

    static QSGTexture *textureOf(QSGNode *node)
    {
        if (auto *tile = dynamic_cast<QSGImageNode *>(node)) {
            return tile->texture();
        }
        if (node->type() == QSGNode::GeometryNodeType) {
            // An image of the page (PageCanvas::syncImages).
            QSGMaterial *material = static_cast<QSGGeometryNode *>(node)->material();
            if (auto *textured = dynamic_cast<QSGOpaqueTextureMaterial *>(material)) {
                return textured->texture();
            }
        }
        return nullptr;
    }
    static void collect(QSGNode *node, QList<QSGNode *> &drawing)
    {
        if (node == nullptr) {
            return;
        }
        if (textureOf(node) != nullptr) {
            drawing.append(node);
        }
        for (QSGNode *c = node->firstChild(); c != nullptr; c = c->nextSibling()) {
            collect(c, drawing);
        }
    }
    void textureGone(const QObject *dying)
    {
        const QMutexLocker lock(&m_mutex);
        m_offThread += m_textures.take(dying).thread == QThread::currentThread() ? 0 : 1;
        for (auto it = m_nodes.cbegin(); it != m_nodes.cend(); ++it) {
            m_dangling += textureOf(it.key()) == dying ? 1 : 0;
        }
    }

    mutable QMutex m_mutex;
    QHash<QSGNode *, bool> m_nodes; // alive, and whether mark() saw it
    QHash<const QObject *, Texture> m_textures; // alive
    int m_dangling = 0;
    int m_offThread = 0;
    const QThread *m_renderThread = nullptr;
    QObject m_scope; // the connections end with the watch
};
