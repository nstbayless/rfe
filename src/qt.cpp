#include <vector>
/* The window, with Qt Widgets, behind a small C interface for qt.rs. In big picture mode its menus
 * are pictures that Rust draws (menu.rs) instead of widgets. Everything runs on
 * the main thread; Rust keeps its own loop and calls rfq_poll once a frame.
 *
 * The game is drawn into a QWindow of its own rather than a QOpenGLWidget: that one is composed
 * with the rest of the window by Qt, at a time of Qt's choosing, while the emulation has to
 * decide itself when to swap and whether to wait for vsync. */
#include <algorithm>
#include <QRegularExpression>
#include <QTabWidget>
#include <QtGui/QOpenGLContext>
#include <QtGui/QtGui>
#include <QtWidgets/QtWidgets>
#include <clocale>
#include <cstdint>
#include <dlfcn.h>

extern "C" void rfe_meanwhile(void);

extern "C" {
struct ZqEvents {
    uint32_t keys; /* one bit for each target of input.rs */
    int32_t mouse_x, mouse_y, moved_x, moved_y; /* pixels */
    bool mouse_inside, mouse_left, mouse_right;
    bool quit, retime, reset, paused, gamepads;
    int32_t captured; /* a key pressed since rfq_capture_key, or 0 */
    int32_t page; /* of the pause menu that is wanted: PAGE_... */
    const char *open; /* this is valid until the next call */
    const char *add_folder, *remove_folder; /* of games, or null */
    bool add_server; /* a folder on one is wanted */
    bool netplay; /* its pages are */
    double cache;    /* in GiB; below 0: not changed */
    int32_t game_action; /* what to do with game: DO_... */
    const char *game;
    double reserve, small; /* in MiB; these count if cache does */
    int32_t scan_at_start; /* below 0: not changed */
    bool rescan;
    bool big_picture; /* instead of this window */
};
}

/* Rust's (disk.rs) */
extern "C" char *rfe_disk_usage(bool copiesOnly);
extern "C" char *rfe_disk_remove(const char *file, bool unkeep);
extern "C" void rfe_free(char *text);
/* qt/hacks.rs */
/* Of the game that rfq_saves is about; changing: to_group below 0 deletes */
extern "C" char *rfe_saves(void);
/* Null if there is none */
extern "C" char *rfe_core_of(const char *path);
extern "C" char *rfe_screens_of(const char *path);
extern "C" char *rfe_saves_of(const char *path);
extern "C" char *rfe_saves_change(bool state, int group, int line, int to_group, int to_line);
extern "C" int rfe_hacks(const char *path, int *all);
/* qt/achievements.rs */
extern "C" char *rfe_options();
extern "C" char *rfe_web_state();
extern "C" void rfe_update_check();
extern "C" char *rfe_update_state();
extern "C" char *rfe_update_waiting();
extern "C" void rfe_update_discard();
extern "C" char *rfe_set_options(const char *json);
extern "C" char *rfe_sign_in(const char *user, const char *password);
extern "C" char *rfe_sign_out();

namespace {

QJsonObject storedOptions();

enum { IS_OWN, IS_CACHED, IS_ON_SERVER, IS_KEPT }; /* as in warm.rs */
enum { DO_NOTHING, DO_LAUNCH, DO_KEEP, DO_CORE, DO_SETTINGS, DO_EDIT, DO_CONTENTS, DO_ACHIEVEMENTS, DO_REMOVE, DO_LAUNCH_OLD, DO_HACKS, DO_MANUAL, DO_SAVES, DO_DUAL }; /* as in game_page.rs */
enum { NO_PAGE, PAGE_MAIN, PAGE_SAVE, PAGE_LOAD, PAGE_OPTIONS, PAGE_SHADERS, PAGE_ACHIEVEMENTS, PAGE_MANUAL, PAGE_DUAL, PAGE_CABLE };

struct KeyUse { int code, target; bool down; }; /* code: a Qt::Key or XK_Shift_R */
std::vector<KeyUse> keys;
bool capturing = false;
bool watching = false;
const int XK_Shift_R = 0xffe2; /* the same on X11 and Wayland; Qt::Key has only one Shift */

ZqEvents events;
QByteArray openPath, addFolder, removeFolder, gamePath;
int gameAction = DO_NOTHING;
QImage placeIcons[4];

/* A number in a green circle */
QIcon bubble(int number)
{
    QPixmap image(64, 64);
    image.fill(Qt::transparent);
    QPainter p(&image);
    p.setRenderHint(QPainter::Antialiasing);
    p.setPen(Qt::NoPen);
    p.setBrush(QColor(0x1c, 0x8a, 0x43));
    p.drawEllipse(image.rect());
    QFont font;
    font.setBold(true);
    font.setPixelSize(number > 9 ? 34 : 46);
    p.setFont(font);
    p.setPen(Qt::white);
    p.drawText(image.rect(), Qt::AlignCenter, QString::number(number));
    return QIcon(image);
}

/* In the colours that text has */
QIcon placeIcon(int place)
{
    QIcon icon;
    for (auto [mode, role] : {std::pair(QIcon::Normal, QPalette::Text), std::pair(QIcon::Selected, QPalette::HighlightedText)}) {
        QImage image = placeIcons[place];
        QPainter p(&image);
        p.setCompositionMode(QPainter::CompositionMode_SourceIn);
        p.fillRect(image.rect(), QApplication::palette().color(role));
        p.end();
        icon.addPixmap(QPixmap::fromImage(image), mode);
    }
    return icon;
}
bool addServer;
bool netplay;
bool pauseOnBlur = true;
double cacheSize = 4, reserveSize = 128, smallSize = 4, newCacheSize = -1;
bool scanAtStart = true, rescan;
int newScanAtStart = -1;
QList<double> cachedGames; /* how large they are, in MiB */
QStringList gameFolders;
int answer = -1; /* -1: none yet, -2: given up, else a line of the list, plus one of these: */
const int TURN_LEFT = 1 << 20, TURN_RIGHT = 1 << 21;
const int CLEAR = 1 << 22, ADD = 1 << 23, MOVED = 1 << 24; /* MOVED: from << 12, and to */
bool checks = false; /* The lines have boxes to tick. */
bool toIntegrations = false; /* The settings open there. */
bool turns = false; /* Do left and right change what is in the line? */
bool edits = false; /* Is it a list of buttons to change? */

void releaseKeys()
{
    for (KeyUse &k : keys)
        k.down = false;
    events.keys = 0;
}

void useKey(int32_t code, bool down)
{
    events.keys = 0;
    for (KeyUse &use : keys) {
        if (use.code == code)
            use.down = down;
        events.keys |= uint32_t(use.down) << use.target;
    }
}

class GameView : public QWindow {
public:
    QOpenGLContext *context = nullptr, *coreContext = nullptr;
    ~GameView() override
    {
        delete context;
        delete coreContext;
    }

protected:
    void exposeEvent(QExposeEvent *) override { events.retime = true; }
    void resizeEvent(QResizeEvent *) override { events.retime = true; }
};

/* The second display of a PC, for the other screen of a DS or 3DS. The game's own context draws on it, too. It never has the
 * keyboard: that stays with the game's window. */
class SecondView : public QWindow {
public:
    bool inside = false, down = false, paced = false;
    QPointF at;

    SecondView(const QSurfaceFormat &format, QScreen *where) : QWindow(where)
    {
        setFlags(Qt::FramelessWindowHint | Qt::WindowDoesNotAcceptFocus);
        setSurfaceType(QSurface::OpenGLSurface);
        setFormat(format);
        setTitle("ReallyFriendlyEmulator");
        setGeometry(where->geometry());
        showFullScreen();
    }

protected:
    void mouseMoveEvent(QMouseEvent *e) override { use(e); }
    void mousePressEvent(QMouseEvent *e) override { use(e); }
    void mouseReleaseEvent(QMouseEvent *e) override { use(e); }
    bool event(QEvent *e) override
    {
        if (e->type() == QEvent::Leave)
            inside = down = false;
        return QWindow::event(e);
    }

private:
    void use(QMouseEvent *e)
    {
        at = e->position() * devicePixelRatio();
        inside = true;
        down = e->buttons() & Qt::LeftButton;
    }
};
SecondView *second = nullptr;

void leaveSecond()
{
    delete second;
    second = nullptr;
}

/* How large it is really, or in pixels if one of them does not say */
bool isLarger(QScreen *a, QScreen *b)
{
    auto area = [](QSizeF s) { return s.width() * s.height(); };
    if (a->physicalSize().isEmpty() || b->physicalSize().isEmpty())
        return area(QSizeF(a->size()) * a->devicePixelRatio()) > area(QSizeF(b->size()) * b->devicePixelRatio());
    return area(a->physicalSize()) > area(b->physicalSize());
}

enum MenuEvent { Up, Down, Left, Right, Accept, Back, Hover, Click, Type, Erase, Release, Wheel, PageUp, PageDown };
struct MenuInput { int what, x, y; };
QQueue<MenuInput> menuInput;
int heldArrow = -1, heldKey = -1;
bool menuOver = false; /* A page is drawn over the game, in its window, which hands on what is done there. */
/* All that are held: 1 << Up etc. */
int arrows = 0;

int arrowOf(int key)
{
    return key == Qt::Key_Up ? Up : key == Qt::Key_Down ? Down : key == Qt::Key_Left ? Left : key == Qt::Key_Right ? Right : -1;
}

/* Shows the menu of big picture mode and hands on what is done to it. */
class MenuView : public QWidget {
public:
    QImage picture;

    MenuView()
    {
        setFocusPolicy(Qt::StrongFocus);
        setMouseTracking(true);
        setAttribute(Qt::WA_OpaquePaintEvent);
    }

    /* What is done in the game's window while a page is over it. False: nothing of that */
    bool take(QEvent *e)
    {
        switch (e->type()) {
        case QEvent::KeyPress: keyPressEvent(static_cast<QKeyEvent *>(e)); return true;
        case QEvent::KeyRelease: keyReleaseEvent(static_cast<QKeyEvent *>(e)); return true;
        case QEvent::MouseMove: mouseMoveEvent(static_cast<QMouseEvent *>(e)); return true;
        case QEvent::MouseButtonPress: mousePressEvent(static_cast<QMouseEvent *>(e)); return true;
        case QEvent::MouseButtonRelease: mouseReleaseEvent(static_cast<QMouseEvent *>(e)); return true;
        case QEvent::Wheel: wheelEvent(static_cast<QWheelEvent *>(e)); return true;
        case QEvent::FocusOut: focusOutEvent(static_cast<QFocusEvent *>(e)); return false;
        default: return false;
        }
    }

protected:
    void paintEvent(QPaintEvent *) override
    {
        QPainter p(this);
        if (picture.isNull())
            p.fillRect(rect(), Qt::black);
        else
            p.drawImage(rect(), picture);
    }

    void keyPressEvent(QKeyEvent *e) override
    {
        switch (e->key()) {
        case Qt::Key_Up:
        case Qt::Key_Down:
        case Qt::Key_Left:
        case Qt::Key_Right:
            /* How they repeat is up to Rust, as for gamepads. */
            if (!e->isAutoRepeat()) {
                heldArrow = arrowOf(e->key());
                arrows |= 1 << heldArrow;
                heldKey = e->key();
                menuInput.enqueue({heldArrow, 0, 0});
            }
            break;
        case Qt::Key_Backspace: menuInput.enqueue({Erase, 0, 0}); break;
        case Qt::Key_PageUp: menuInput.enqueue({PageUp, 0, 0}); break;
        case Qt::Key_PageDown: menuInput.enqueue({PageDown, 0, 0}); break;
        case Qt::Key_Return:
        case Qt::Key_Enter:
            if (!e->isAutoRepeat())
                menuInput.enqueue({Accept, 0, 0});
            break;
        case Qt::Key_Escape:
            if (!e->isAutoRepeat())
                menuInput.enqueue({Back, 0, 0});
            break;
        default:
            if (e->matches(QKeySequence::Paste))
                type(QGuiApplication::clipboard()->text());
            else if (!(e->modifiers() & (Qt::ControlModifier | Qt::AltModifier | Qt::MetaModifier)))
                type(e->text());
            QWidget::keyPressEvent(e);
        }
    }

    /* A notch is 120. */
    void wheelEvent(QWheelEvent *e) override { menuInput.enqueue({Wheel, -e->angleDelta().y() * 2 / 3, 0}); }

    void keyReleaseEvent(QKeyEvent *e) override
    {
        if (e->isAutoRepeat())
            return;
        if (arrowOf(e->key()) >= 0)
            arrows &= ~(1 << arrowOf(e->key()));
        if (e->key() == heldKey)
            heldArrow = heldKey = -1;
    }

    /* Releases would go elsewhere. */
    void focusOutEvent(QFocusEvent *) override { heldArrow = heldKey = -1, arrows = 0; }

    void mouseMoveEvent(QMouseEvent *e) override { mouse(Hover, e); }
    void mousePressEvent(QMouseEvent *e) override
    {
        if (e->button() == Qt::LeftButton)
            mouse(Click, e);
    }
    void mouseReleaseEvent(QMouseEvent *e) override
    {
        if (e->button() == Qt::LeftButton)
            mouse(Release, e);
    }

private:
    void type(const QString &text)
    {
        for (uint c : text.toUcs4())
            menuInput.enqueue({Type, int(c), 0});
    }

    void mouse(int what, QMouseEvent *e)
    {
        QPointF at = e->position() * devicePixelRatio();
        menuInput.enqueue({what, int(at.x()), int(at.y())});
    }
};

enum PadsEvent { Start, Cancel, Port, PadType, Mapping, Customize, KeyUsed, Multitap };
struct PadsInput { int what, row, value; };
QQueue<PadsInput> padsInput;

QString str(const char *s);
extern "C" const char *rfe_text(const char *id);
/* The text for this in the user's language: text.rs */
const char *T(const char *id) { return rfe_text(id); }
QStringList glyphFonts;

/* A button, an arrow, and what presses it, as qt.rs's c_glyphs has them. room: for so many */
QSize glyphsSize(int room) { return {104 + (room - 1) * 42, 34}; }

QIcon glyphs(const QString &pair, const QWidget *for_widget, int room)
{
    if (pair.isEmpty())
        return QIcon();
    double d = for_widget->devicePixelRatio();
    QPixmap picture((QSizeF(glyphsSize(room)) * d).toSize());
    picture.setDevicePixelRatio(d);
    picture.fill(Qt::transparent);
    QPainter p(&picture);
    p.setRenderHint(QPainter::Antialiasing);
    p.setPen(QPen(for_widget->palette().color(QPalette::Text), 1.5));
    QStringList both = pair.split('\n');
    QFont icons, text = for_widget->font();
    icons.setFamilies(glyphFonts);
    icons.setPixelSize(28);
    text.setPixelSize(14);
    for (int i = 0; i < both.size() && i <= room; i++) {
        QRectF at(i ? 20 + i * 42 : 0, 0, 42, 34);
        if (both[i].startsWith(QChar(1))) {
            QString name = both[i].mid(1);
            /* A longer one is beside it in words. */
            if (name.size() > 4)
                continue;
            p.setFont(text);
            p.drawRoundedRect(at.adjusted(4, 5, -4, -5), 7, 7);
            p.drawText(at, Qt::AlignCenter, name);
        } else if (both[i].startsWith(QChar(2))) {
            QFont word = text;
            word.setPixelSize(10);
            p.setFont(word);
            p.drawText(at, Qt::AlignCenter | Qt::TextDontClip, both[i].mid(1));
        } else {
            bool small = both[i].startsWith(QChar(3)), yellow = both[i].startsWith(QChar(4));
            QPen usual = p.pen();
            if (yellow)
                p.setPen(usual.color().lightness() > 127 ? QColor(0xff, 0xd2, 0x3c) : QColor(0xa8, 0x78, 0));
            icons.setPixelSize(small || yellow ? 20 : 28);
            p.setFont(icons);
            p.drawText(at, Qt::AlignCenter, small || yellow ? both[i].mid(1) : both[i]);
            p.setPen(usual);
        }
    }
    p.setFont(text);
    p.drawText(QRectF(42, 0, 20, 34), Qt::AlignCenter, QString::fromUtf8("←"));
    p.end();
    QIcon icon;
    /* The same when selected, not tinted */
    icon.addPixmap(picture, QIcon::Normal);
    icon.addPixmap(picture, QIcon::Selected);
    return icon;
}

/* The background of a row, which lights up for a bit */
class Backdrop : public QWidget {
public:
    Backdrop()
    {
        fade.setDuration(700);
        fade.setStartValue(1.0);
        fade.setKeyValueAt(0.35, 1.0);
        fade.setEndValue(0.0);
        connect(&fade, &QVariantAnimation::valueChanged, this, [this] { update(); });
    }

    void light()
    {
        fade.stop();
        fade.start();
    }

protected:
    void paintEvent(QPaintEvent *) override
    {
        QPainter p(this);
        p.setRenderHint(QPainter::Antialiasing);
        p.setPen(Qt::NoPen);
        p.setBrush(palette().alternateBase());
        p.drawRoundedRect(rect(), 6, 6);
        if (fade.state() == QAbstractAnimation::Running) {
            QColor c = palette().color(QPalette::Highlight);
            c.setAlphaF(0.75 * fade.currentValue().toDouble());
            p.setBrush(c);
            p.drawRoundedRect(rect(), 6, 6);
        }
    }

private:
    QVariantAnimation fade;
};

/* The gamepad setup of the desktop window: a row for each gamepad, and one for the keyboard */
class PadsPage : public QWidget {
public:
    struct Row {
        Backdrop *back;
        QLabel *picture, *name, *warning;
        QComboBox *port, *type, *mapping;
        QPushButton *customize;
    };
    QLabel *title = new QLabel, *system = new QLabel;
    QVector<Row> rows;
    QPushButton *start = new QPushButton, *cancel = new QPushButton(T("Quit"));
    QLabel *tapName = new QLabel(T("&Multitap:"));
    QComboBox *tap = new QComboBox;
    /* In netplay */
    QLabel *others = new QLabel, *waiting = new QLabel;
    /* Where the HTTP gamepad is found */
    QLabel *code = new QLabel, *url = new QLabel, *via = new QLabel(T("Gamepad via web browser"));

    PadsPage()
    {
        QFont large = font();
        large.setPointSizeF(large.pointSizeF() * 1.5);
        large.setBold(true);
        title->setFont(large);
        title->setTextFormat(Qt::PlainText);
        title->setWordWrap(true);
        auto *help = new QLabel(T("Press a button to identify a gamepad."));
        auto *buttons = new QHBoxLayout;
        buttons->addStretch();
        buttons->addWidget(cancel);
        buttons->addWidget(start);
        connect(start, &QPushButton::clicked, this, [] { padsInput.enqueue({Start, 0, 0}); });
        connect(cancel, &QPushButton::clicked, this, [] { padsInput.enqueue({Cancel, 0, 0}); });
        start->setDefault(true);
        start->setAutoDefault(true);
        auto *scroll = new QScrollArea;
        scroll->setWidgetResizable(true);
        scroll->setFrameShape(QFrame::NoFrame);
        scroll->setWidget(inside);
        auto *outer = new QVBoxLayout(inside);
        outer->setContentsMargins(0, 0, 0, 0);
        outer->addLayout(grid);
        outer->addStretch();
        grid->setHorizontalSpacing(10);
        grid->setVerticalSpacing(0);
        grid->setColumnStretch(1, 3);
        for (int column : {2, 3, 4})
            grid->setColumnStretch(column, 2);
        const char *names[] = {"", T("Gamepad"), T("Plays as"), T("Plugged in"), T("Buttons")};
        for (int column = 1; column < 5; column++)
            grid->addWidget(new QLabel(names[column]), 0, column);
        auto *l = new QVBoxLayout(this);
        l->setContentsMargins(24, 24, 24, 24);
        l->setSpacing(12);
        auto *top = new QHBoxLayout, *taps = new QHBoxLayout;
        auto *what = new QVBoxLayout, *web = new QVBoxLayout;
        what->setSpacing(12);
        what->addWidget(title);
        what->addWidget(system);
        what->addWidget(help);
        what->addStretch();
        top->addLayout(what, 1);
        web->addWidget(url, 0, Qt::AlignRight);
        web->addWidget(code, 0, Qt::AlignRight);
        web->addWidget(via, 0, Qt::AlignRight);
        web->addStretch();
        top->addLayout(web);
        l->addLayout(top);
        code->hide();
        url->hide();
        via->hide();
        QFont little = font();
        little.setPointSizeF(little.pointSizeF() * 0.9);
        via->setFont(little);
        via->setForegroundRole(QPalette::PlaceholderText);
        url->setTextFormat(Qt::PlainText);
        url->setTextInteractionFlags(Qt::TextSelectableByMouse);
        url->setForegroundRole(QPalette::PlaceholderText);

        tapName->setBuddy(tap);
        tap->setSizeAdjustPolicy(QComboBox::AdjustToContents);
        taps->addWidget(tapName);
        taps->addWidget(tap);
        taps->addStretch();
        l->addLayout(taps);
        connect(tap, &QComboBox::activated, this, [](int v) { padsInput.enqueue({Multitap, 0, v}); });
        l->addWidget(scroll, 1);
        others->setTextFormat(Qt::PlainText);
        others->hide();
        waiting->setTextFormat(Qt::PlainText);
        waiting->setFont(large);
        waiting->hide();
        l->addWidget(others);
        l->addWidget(waiting);
        l->addLayout(buttons);
    }

    void setRows(int n)
    {
        for (const Row &r : rows)
            for (QWidget *w : std::initializer_list<QWidget *>{r.back, r.picture, r.name, r.warning, r.port, r.type, r.mapping, r.customize})
                delete w;
        rows.clear();
        for (int i = 0; i < n; i++) {
            Row r{new Backdrop, new QLabel, new QLabel, new QLabel, new QComboBox, new QComboBox, new QComboBox, new QPushButton(T("Customize…"))};
            int line = i * 3 + 1; /* below each is one for its warning, and a gap */
            grid->setRowMinimumHeight(line, 64);
            grid->setRowMinimumHeight(line + 2, 6);
            grid->addWidget(r.back, line, 0, 2, 7);
            r.warning->setTextFormat(Qt::PlainText);
            r.warning->setWordWrap(true);
            r.warning->setContentsMargins(0, 0, 8, 8);
            grid->addWidget(r.warning, line + 1, 1, 1, 5);
            r.picture->setAlignment(Qt::AlignCenter);
            r.picture->setFixedSize(84, 56);
            r.name->setTextFormat(Qt::RichText);
            r.name->setMinimumWidth(130);
            grid->addWidget(r.picture, line, 0);
            grid->addWidget(r.name, line, 1);
            const char *what[] = {T("Plays as"), T("Plugged in"), T("Buttons")};
            int column = 2;
            for (QComboBox *box : {r.port, r.type, r.mapping}) {
                box->setSizeAdjustPolicy(QComboBox::AdjustToMinimumContentsLengthWithIcon);
                box->setMinimumContentsLength(9);
                box->setAccessibleName(what[column - 2]);
                grid->addWidget(box, line, column++);
            }
            grid->addWidget(r.customize, line, 5);
            grid->setColumnMinimumWidth(6, 2);
            connect(r.port, &QComboBox::activated, this, [i](int v) { padsInput.enqueue({Port, i, v - 1}); });
            connect(r.type, &QComboBox::activated, this, [i](int v) { padsInput.enqueue({PadType, i, v}); });
            connect(r.mapping, &QComboBox::activated, this, [i](int v) { padsInput.enqueue({Mapping, i, v}); });
            connect(r.customize, &QPushButton::clicked, this, [i] { padsInput.enqueue({Customize, i, 0}); });
            rows.append(r);
        }
    }

private:
    QWidget *inside = new QWidget;
    QGridLayout *grid = new QGridLayout;
};

/* The games, as a file manager shows folders: the categories at the left, what is in one at the right. */
class LibraryPage : public QWidget {
public:
    enum { Id = Qt::UserRole, Path, Far, Kept, Can };

    QStandardItemModel *model = new QStandardItemModel(this);
    QTreeView *tree = new QTreeView, *contents = new QTreeView;
    QToolButton *up = new QToolButton;
    QLabel *place = new QLabel, *status = new QLabel, *problem = new QLabel;
    QStackedWidget *middle = new QStackedWidget;
    QLabel *nothing = new QLabel;
    /* While the list is made anew */
    QVector<QStandardItem *> parents;

    explicit LibraryPage(std::function<void()> openFile, std::function<void()> chooseFolder)
    {
        folders->setSourceModel(model);
        tree->setModel(folders);
        tree->setHeaderHidden(true);
        contents->setModel(model);
        contents->setRootIsDecorated(false);
        contents->setItemsExpandable(false);
        contents->setAllColumnsShowFocus(true);
        contents->setUniformRowHeights(true);
        contents->setAlternatingRowColors(true);
        contents->setContextMenuPolicy(Qt::CustomContextMenu);
        connect(contents, &QTreeView::customContextMenuRequested, this, [this](const QPoint &at) { gameMenu(at); });
        for (QTreeView *v : {tree, contents})
            v->setEditTriggers(QAbstractItemView::NoEditTriggers);
        connect(tree->selectionModel(), &QItemSelectionModel::currentChanged, this, [this](const QModelIndex &now) { show(folders->mapToSource(now)); });
        connect(contents, &QTreeView::activated, this, [this](const QModelIndex &i) { open(i); });
        up->setIcon(QIcon::fromTheme("go-up", style()->standardIcon(QStyle::SP_FileDialogToParent)));
        up->setText(T("Up"));
        up->setToolTip(T("Up (Alt+Up)"));
        up->setShortcut(QKeySequence("Alt+Up"));
        up->setAutoRaise(true);
        connect(up, &QToolButton::clicked, this, [this] {
            QModelIndex now = tree->currentIndex();
            if (now.parent().isValid())
                tree->setCurrentIndex(now.parent());
        });
        auto *add = new QPushButton(QIcon::fromTheme("folder-new"), T("Add Games Folder…"));
        connect(add, &QPushButton::clicked, this, chooseFolder);
        auto *server = new QPushButton(QIcon::fromTheme("network-server"), T("Add Server…"));
        connect(server, &QPushButton::clicked, this, [] { addServer = true; });
        auto *file = new QPushButton(QIcon::fromTheme("document-open"), T("Open Game…"));
        connect(file, &QPushButton::clicked, this, openFile);
        auto *bar = new QHBoxLayout;
        bar->addWidget(up);
        bar->addWidget(place, 1);
        bar->addWidget(add);
        bar->addWidget(server);
        bar->addWidget(file);
        auto *split = new QSplitter;
        split->addWidget(tree);
        split->addWidget(contents);
        split->setStretchFactor(1, 1);
        split->setSizes({220, 560});
        nothing->setAlignment(Qt::AlignCenter);
        nothing->setWordWrap(true);
        middle->addWidget(split);
        middle->addWidget(nothing);
        problem->setTextFormat(Qt::PlainText);
        problem->setWordWrap(true);
        problem->setTextInteractionFlags(Qt::TextSelectableByMouse);
        auto *all = new QVBoxLayout(this);
        all->addLayout(bar);
        all->addWidget(problem);
        all->addWidget(middle, 1);
        all->addWidget(status);
    }

    void begin()
    {
        open_.clear();
        remember(folders->index(0, 0));
        now = tree->currentIndex().data(Id).toString();
        chosen = contents->currentIndex().siblingAtColumn(0).data(Id).toString();
        model->clear();
        model->setHorizontalHeaderLabels({T("Name"), T("System"), T("Release"), T("Publisher")});
        parents = {model->invisibleRootItem()};
    }

    /* depth: 1 for what is in "All Games", which is 0 */
    void add(int depth, const QString &name, const QString &id, const QByteArray &path, const QStringList &details, int place, int can)
    {
        /* Looking them up takes a tenth of a second for each. */
        static const QIcon folder = QIcon::fromTheme("folder", style()->standardIcon(QStyle::SP_DirIcon)), game = QIcon::fromTheme("input-gaming");
        auto *item = new QStandardItem(path.isEmpty() ? folder : game, name);
        item->setData(id, Id);
        item->setData(path, Path);
        item->setData(place == IS_ON_SERVER, Far);
        item->setData(bool(can & 1), Kept);
        item->setData(can, Can);
        if (place != IS_OWN) {
            item->setIcon(placeIcon(place));
            item->setToolTip(place == IS_ON_SERVER ? T("Remote: downloaded on launch") : place == IS_KEPT ? T("Kept") : T("Cached"));
        }
        QList<QStandardItem *> row = {item};
        for (const QString &d : details)
            row << new QStandardItem(d);
        parents.resize(depth + 1);
        parents[depth]->appendRow(row);
        parents << item;
    }

    void end()
    {
        QModelIndex root = folders->index(0, 0);
        tree->expand(root);
        QModelIndex wanted = restore(root);
        tree->setCurrentIndex(wanted.isValid() ? wanted : root);
        QModelIndex here = contents->rootIndex();
        for (int i = 0; i < model->rowCount(here); i++)
            if (!chosen.isEmpty() && model->index(i, 0, here).data(Id).toString() == chosen)
                contents->setCurrentIndex(model->index(i, 0, here));
        middle->setCurrentIndex(model->rowCount(model->index(0, 0)) ? 0 : 1);
    }

private:
    /* Only what has something in it */
    class Folders : public QSortFilterProxyModel {
    public:
        using QSortFilterProxyModel::QSortFilterProxyModel;
        bool filterAcceptsRow(int row, const QModelIndex &parent) const override { return sourceModel()->index(row, 0, parent).data(Path).toByteArray().isEmpty(); }
        bool filterAcceptsColumn(int column, const QModelIndex &) const override { return column == 0; }
    };
    Folders *folders = new Folders(this);
    QSet<QString> open_;
    QString now, chosen;

    void remember(const QModelIndex &i)
    {
        if (!i.isValid() || !tree->isExpanded(i))
            return;
        open_ << i.data(Id).toString();
        for (int c = 0; c < folders->rowCount(i); c++)
            remember(folders->index(c, 0, i));
    }

    /* Returns where the user was. */
    QModelIndex restore(const QModelIndex &i)
    {
        QString id = i.data(Id).toString();
        if (open_.contains(id))
            tree->expand(i);
        QModelIndex found = id == now ? i : QModelIndex();
        for (int c = 0; c < folders->rowCount(i); c++) {
            QModelIndex in = restore(folders->index(c, 0, i));
            if (in.isValid())
                found = in;
        }
        return found;
    }

    void show(const QModelIndex &folder)
    {
        contents->setRootIndex(folder);
        /* The files of one game have long names, with their hashes. */
        contents->setColumnWidth(0, folder.data(Id).toString().endsWith(QChar(0x1f)) ? 420 : 210);
        contents->setColumnWidth(1, 160);
        contents->setColumnWidth(2, 80);
        up->setEnabled(folder.parent().isValid());
        QStringList names;
        for (QModelIndex i = folder; i.isValid(); i = i.parent())
            names.prepend(i.data().toString());
        place->setText(names.join(" \u203a "));
    }

    /* What can be done with a game */
    void gameMenu(const QPoint &at)
    {
        QModelIndex i = contents->indexAt(at).siblingAtColumn(0);
        QByteArray path = i.data(Path).toByteArray();
        if (path.isEmpty())
            return;
        const bool old = i.data(Can).toInt() & 16;
        QString star = i.data(Far).toBool() || old ? "*" : "";
        QMenu menu(this);
        menu.setToolTipsVisible(true);
        menu.setDefaultAction(menu.addAction(QIcon::fromTheme("media-playback-start"), (old ? T("&Update && Launch") : T("&Launch")) + star, this, [path] { openPath = path; }));
        auto add = [&](const char *icon, const QString &name, int action) {
            return menu.addAction(QIcon::fromTheme(icon), name, this, [this, path, action, title = i.data().toString()] {
                if (action == DO_REMOVE) {
                    QMessageBox ask(QMessageBox::Question, title, T("Delete the downloaded game. Saves are kept."), QMessageBox::Cancel, this);
                    QPushButton *yes = ask.addButton(T("Remove"), QMessageBox::AcceptRole);
                    ask.setDefaultButton(QMessageBox::Cancel);
                    ask.exec();
                    if (ask.clickedButton() != yes)
                        return;
                }
                gamePath = path;
                gameAction = action;
            });
        };
        if (old)
            add("media-playback-start", T("&Launch"), DO_LAUNCH_OLD)->setToolTip(T("Current version, without updating"));
        if (path.contains("://")) {
            QAction *keep = add("document-save", T("&Keep") + star, DO_KEEP);
            keep->setCheckable(true);
            keep->setChecked(i.data(Kept).toBool());
            keep->setToolTip(T("Store permanently, outside the cache"));
            if (i.data(Can).toInt() & 8)
                add("edit-delete", T("&Remove"), DO_REMOVE)->setToolTip(T("Delete the downloaded game. Saves are kept."));
        }
        if (!star.isEmpty())
            for (QAction *a : menu.actions())
                if (a->text().endsWith("*"))
                    a->setToolTip(a->toolTip() + "\n" + (old ? T("* Update available") : T("* Download required")));
        if (i.data(Can).toInt() & 4 && storedOptions()["achievements"].toBool())
            add("games-achievements", T("&Achievements…"), DO_ACHIEVEMENTS);
        menu.addSeparator();
        if (char *core = rfe_core_of(path.constData())) {
            add("cpu", QString(T("&Core…")) + "\t" + QString::fromUtf8(core), DO_CORE);
            rfe_free(core);
        } else
            add("cpu", T("Set &Core…"), DO_CORE);
        add("configure", T("&Settings…"), DO_SETTINGS);
        if (char *name = rfe_screens_of(path.constData())) {
            add("video-display", QString::fromUtf8(name) + "…", DO_DUAL);
            rfe_free(name);
        }
        int all = 0;
        if (int hacks = rfe_hacks(path.constData(), &all); hacks >= 0) {
            QAction *a = add("", T("Cheats, &Hacks, && Patches…"), DO_HACKS);
            if (all > 0) /* where a shortcut would be */
                a->setText(a->text() + "\t" + QString(T("%1/%2 applied")).arg(hacks).arg(all));
            if (hacks > 0) {
                a->setIcon(bubble(hacks));
                a->setIconVisibleInMenu(true);
                a->setToolTip(QString(T("Hacks enabled: %1")).arg(hacks));
            }
        }
        if (char *saved = rfe_saves_of(path.constData())) {
            add("document-save", QString(T("Saved &Data…")) + "\t" + QString::fromUtf8(saved), DO_SAVES);
            rfe_free(saved);
        }
        add("application-pdf", T("Ma&nual…"), DO_MANUAL);
        add("document-edit", T("&Metadata…"), DO_EDIT);
        if (i.data(Can).toInt() & 2)
            add("media-optical", T("&Inspect Contents…"), DO_CONTENTS);
        menu.exec(contents->viewport()->mapToGlobal(at));
    }

    void open(const QModelIndex &at)
    {
        QModelIndex i = at.siblingAtColumn(0);
        QByteArray path = i.data(Path).toByteArray();
        if (!path.isEmpty())
            openPath = path;
        else
            tree->setCurrentIndex(folders->mapFromSource(i));
    }
};

/* What the settings are that Rust keeps by itself */
QJsonObject storedOptions()
{
    char *text = rfe_options();
    QJsonObject options = QJsonDocument::fromJson(text).object();
    rfe_free(text);
    return options;
}

/* Text for rfe_free */
QString taken(char *text)
{
    QString s = QString::fromUtf8(text);
    rfe_free(text);
    return s;
}

/* A size in MiB or GiB. Below one it is in the next smaller unit, which may also be typed. */
class SizeBox : public QDoubleSpinBox
{
public:
    QString unit;

    QString textFromValue(double value) const override
    {
        if (value > 0 && value < 1)
            return QString::number(qRound(value * 1024)) + smaller();
        return QString::number(value, 'g', 10) + unit;
    }

    double valueFromText(const QString &text) const override
    {
        QString number = text;
        double much = number.remove(QRegularExpression("[^0-9.]")).toDouble();
        return isSmaller(text) ? much / 1024 : much;
    }

    QValidator::State validate(QString &text, int &) const override
    {
        static const QRegularExpression size("^\\s*[0-9]*\\.?[0-9]*\\s*[KMG]?i?B?\\s*$", QRegularExpression::CaseInsensitiveOption);
        if (!size.match(text).hasMatch() && text != specialValueText())
            return QValidator::Invalid;
        return valueFromText(text) <= maximum() ? QValidator::Acceptable : QValidator::Invalid;
    }

private:
    QString smaller() const { return unit == " GiB" ? " MiB" : " KiB"; }
    bool isSmaller(const QString &text) const { return text.contains(smaller().at(1), Qt::CaseInsensitive); }
};


struct UsageBar : QWidget {
    std::function<void(int)> clicked;

    UsageBar()
    {
        setFixedHeight(30);
        setMouseTracking(true);
    }

    void set(const QJsonArray &all)
    {
        parts = all;
        update();
    }

    void select(int part)
    {
        selected = part;
        update();
    }

private:
    QJsonArray parts;
    int selected = -1;

    /* Small ones can be seen, too. */
    QList<QRectF> places() const
    {
        double all = 0;
        int count = 0;
        for (const QJsonValue &v : parts) {
            all += v["bytes"].toDouble();
            count += v["bytes"].toDouble() > 0;
        }
        const double least = 5, room = width() - count * (least + 2);
        QList<QRectF> out;
        double x = 0;
        for (const QJsonValue &v : parts) {
            double bytes = v["bytes"].toDouble(), w = bytes > 0 ? least + room * bytes / all : 0;
            out << QRectF(x, 0, w, height());
            x += w > 0 ? w + 2 : 0;
        }
        return out;
    }

    int at(QPointF p) const
    {
        QList<QRectF> all = places();
        for (int i = 0; i < all.size(); i++)
            if (all[i].contains(p))
                return i;
        return -1;
    }

    void paintEvent(QPaintEvent *) override
    {
        QPainter p(this);
        p.setRenderHint(QPainter::Antialiasing);
        QList<QRectF> all = places();
        for (int i = 0; i < all.size(); i++) {
            if (all[i].isEmpty())
                continue;
            p.setPen(i == selected ? QPen(palette().color(QPalette::WindowText), 2) : QPen(Qt::NoPen));
            p.setBrush(QColor(parts.at(i)["colour"].toString()));
            p.drawRoundedRect(all[i].adjusted(1, 1, -1, -1), 3, 3);
        }
    }

    void mouseMoveEvent(QMouseEvent *e) override
    {
        int part = at(e->position());
        setCursor(part >= 0 ? Qt::PointingHandCursor : Qt::ArrowCursor);
        setToolTip(part < 0 ? QString() : parts.at(part)["name"].toString() + ": " + parts.at(part)["size"].toString());
    }

    void mousePressEvent(QMouseEvent *e) override
    {
        int part = at(e->position());
        if (part >= 0 && clicked)
            clicked(part);
    }
};

class MainWindow : public QMainWindow {
public:
    QStackedWidget *pages = new QStackedWidget;
    QWidget *chooser = new QWidget, *progress = new QWidget;
    PadsPage *pads = new PadsPage;
    LibraryPage *library = new LibraryPage([this] { chooseFile(); }, [this] { chooseFolder(); });
    QLabel *title = new QLabel, *system = new QLabel, *text = new QLabel, *problem = new QLabel, *status = new QLabel;
    QListWidget *list = new QListWidget;
    /* What is said of the current line, and in two boxes above it. See rfq_describe */
    QLabel *facts = new QLabel, *boxed = new QLabel;
    QPlainTextEdit *about = new QPlainTextEdit;
    QStringList abouts, allFacts, boxes;
    QWidget *places = new QWidget;
    QPushButton *use = new QPushButton;
    /* These three only for changing what buttons do */
    QPushButton *add = new QPushButton(T("Add…")), *clear = new QPushButton(T("Clear")), *restore = new QPushButton(T("Restore Defaults"));
    QProgressBar *bar = new QProgressBar;
    QPushButton *launchNow;
    QAction *pause, *reset, *gamepads, *full;
    GameView *view = nullptr;
    QWidget *container = nullptr;
    QPointF lastMouse;
    bool haveMouse = false;

    /* Only in big picture mode */
    MenuView *menu = nullptr;

    MainWindow()
    {
        setWindowTitle("ReallyFriendlyEmulator");
        setAcceptDrops(true);
        setCentralWidget(pages);
        buildMenus();

        QFont large = font();
        large.setPointSizeF(large.pointSizeF() * 1.5);
        large.setBold(true);
        title->setFont(large);
        problem->setTextInteractionFlags(Qt::TextSelectableByMouse);
        for (QLabel *l : {title, system, text, problem}) {
            l->setWordWrap(true);
            l->setTextFormat(Qt::PlainText); /* file names and cores' messages */
        }
        auto *warning = new QHBoxLayout;
        warningIcon->setPixmap(style()->standardIcon(QStyle::SP_MessageBoxWarning).pixmap(32));
        warning->addWidget(warningIcon, 0, Qt::AlignTop);
        warning->addWidget(problem, 1);
        auto *buttons = new QDialogButtonBox(QDialogButtonBox::Close);
        buttons->addButton(use, QDialogButtonBox::AcceptRole);
        buttons->addButton(add, QDialogButtonBox::ActionRole);
        buttons->addButton(clear, QDialogButtonBox::ActionRole);
        buttons->addButton(restore, QDialogButtonBox::ResetRole);
        connect(add, &QPushButton::clicked, this, [this] { answer = qMax(list->currentRow(), 0) + ADD; });
        connect(clear, &QPushButton::clicked, this, [this] { answer = list->currentRow() + CLEAR; });
        connect(restore, &QPushButton::clicked, this, [this] { answer = list->count(); });
        connect(use, &QPushButton::clicked, this, [this] { choose(list->currentItem()); });
        connect(list, &QListWidget::itemActivated, this, [this](QListWidgetItem *i) { choose(i); });
        connect(list, &QListWidget::itemChanged, this, [this](QListWidgetItem *i) {
            if (checks)
                answer = list->row(i);
        });
        connect(list->model(), &QAbstractItemModel::rowsMoved, this, [](const QModelIndex &, int from, int, const QModelIndex &, int to) {
            if (checks)
                answer = MOVED + (from << 12) + (to > from ? to - 1 : to);
        });
        connect(list, &QListWidget::currentRowChanged, this, [this](int) { nameButton(); describe(); });
        connect(buttons, &QDialogButtonBox::rejected, this, [] { answer = -2; });
        auto *c = new QVBoxLayout(chooser);
        c->setContentsMargins(24, 24, 24, 24);
        c->setSpacing(12);
        c->addWidget(title);
        c->addWidget(system);
        c->addLayout(warning);
        c->addWidget(places);
        c->addWidget(text);
        c->addWidget(list, 1);
        for (QLabel *l : {facts, boxed}) {
            l->setFrameShape(QFrame::StyledPanel);
            l->setMargin(6);
            l->setWordWrap(true);
            l->setTextFormat(Qt::PlainText);
        }
        about->setReadOnly(true);
        c->addWidget(facts);
        c->addWidget(boxed);
        c->addWidget(about, 1);
        describe();
        c->addWidget(buttons);

        auto *cancel = new QPushButton(T("Cancel"));
        connect(cancel, &QPushButton::clicked, this, [] { answer = -2; });
        auto *p = new QVBoxLayout(progress);
        p->setContentsMargins(24, 24, 24, 24);
        p->addStretch();
        p->addWidget(status);
        p->addWidget(bar);
        launchNow = new QPushButton;
        launchNow->hide();
        connect(launchNow, &QPushButton::clicked, this, [] { answer = 0; });
        auto *row = new QHBoxLayout;
        row->addStretch();
        row->addWidget(launchNow);
        row->addWidget(cancel);
        p->addLayout(row);
        p->addStretch();

        for (QWidget *page : std::initializer_list<QWidget *>{library, chooser, progress, pads})
            pages->addWidget(page);
        qApp->installEventFilter(this);
        inGame(false);
        resize(800, 640);
        connect(qApp, &QGuiApplication::applicationStateChanged, this, [this](Qt::ApplicationState state) {
            if (state != Qt::ApplicationActive && pauseOnBlur && menu && view && !menuOver && pages->currentWidget() == container)
                events.page = PAGE_MAIN;
        });
    }

    void choose(QListWidgetItem *i)
    {
        if (checks && i) {
            if (i->flags() & Qt::ItemIsUserCheckable)
                i->setCheckState(i->checkState() == Qt::Checked ? Qt::Unchecked : Qt::Checked);
        } else
            answer = list->row(i);
    }

    /* Folders, with buttons that open them. Those on servers are only named. */
    void setPlaces(const QStringList &folders)
    {
        delete places->layout();
        qDeleteAll(places->findChildren<QWidget *>(Qt::FindDirectChildrenOnly));
        places->setVisible(!folders.isEmpty());
        auto *grid = new QGridLayout(places);
        grid->setContentsMargins(0, 0, 0, 0);
        grid->setColumnStretch(0, 1);
        grid->addWidget(new QLabel(T("Reading hacks from:")), 0, 0, 1, 2);
        for (const QString &folder : folders) {
            int row = grid->rowCount();
            auto *name = new QLabel(folder);
            name->setTextFormat(Qt::PlainText);
            name->setTextInteractionFlags(Qt::TextSelectableByMouse);
            name->setWordWrap(true);
            grid->addWidget(name, row, 0);
            if (!folder.startsWith('/'))
                continue;
            auto *open = new QPushButton(QIcon::fromTheme("folder-open"), T("Open"));
            open->setAccessibleName(T("Open") + (" " + folder));
            connect(open, &QPushButton::clicked, this, [folder] { QDesktopServices::openUrl(QUrl::fromLocalFile(folder)); });
            grid->addWidget(open, row, 1);
        }
    }

    void setEdits(bool on)
    {
        add->setText(T("Add…"));
        clear->setText(T("Clear"));
        edits = on;
        for (QPushButton *b : {add, clear, restore})
            b->setVisible(on);
        setWaiting(false);
    }

    /* While a button for the current line is awaited, nothing else can be done. */
    void setWaiting(bool yes)
    {
        list->setAttribute(Qt::WA_TransparentForMouseEvents, yes);
        list->viewport()->setAttribute(Qt::WA_TransparentForMouseEvents, yes);
        for (QPushButton *b : {use, add, clear, restore})
            b->setEnabled(!yes);
    }

    void describe()
    {
        int row = list->currentRow();
        about->setVisible(!abouts.isEmpty());
        about->setPlainText(abouts.value(row));
        facts->setText(allFacts.value(row));
        facts->setVisible(!facts->text().isEmpty());
        boxed->setText(boxes.value(row));
        boxed->setVisible(!boxed->text().isEmpty());
    }

    void nameButton()
    {
        QListWidgetItem *i = list->currentItem();
        use->setEnabled(i);
        use->setText(buttonText);
        use->setDefault(true);
    }

    /* what: Left, Right or Back of MenuEvent */
    void act(int what)
    {
        int row = list->currentRow();
        if (what == Back)
            answer = -2;
        else if (row >= 0 && turns && (what == Left || what == Right))
            answer = row + (what == Left ? TURN_LEFT : TURN_RIGHT);
    }

    /* What the page about the console's screens is called; empty: it has one */
    void screens(const QString &name)
    {
        dual->setText(name + "…");
        dual->setVisible(!name.isEmpty());
    }

    void inGame(bool yes)
    {
        for (QAction *a : pausePages)
            a->setEnabled(yes);
        pause->setEnabled(yes);
        reset->setEnabled(yes);
        gamepads->setEnabled(yes);
        pause->setChecked(false);
        if (!yes && isFullScreen() && !menu)
            full->setChecked(false);
        releaseKeys();
        haveMouse = false;
    }

    void becomeBigPicture()
    {
        menu = new MenuView;
        pages->addWidget(menu);
        setAcceptDrops(false);
        setStyleSheet("QMainWindow { background: black }");
        for (QAction *a : findChildren<QAction *>())
            if (a != full)
                a->setShortcuts(QList<QKeySequence>());
        addAction(full); /* the menu bar, which has it, stays hidden */
        menuBar()->hide();
        QSignalBlocker quiet(full);
        full->setChecked(true);
        setWindowState(Qt::WindowFullScreen);
        /* Full size from the start, so as not to depend on a window manager for it. */
        setGeometry(screen()->geometry());
    }

    QLabel *warningIcon = new QLabel;

protected:
    void closeEvent(QCloseEvent *e) override
    {
        /* Rust ends the game first */
        events.quit = true;
        e->ignore();
    }

    void dragEnterEvent(QDragEnterEvent *e) override
    {
        if (e->mimeData()->hasUrls() && e->mimeData()->urls().first().isLocalFile())
            e->acceptProposedAction();
    }

    void dropEvent(QDropEvent *e) override { openPath = QFile::encodeName(e->mimeData()->urls().first().toLocalFile()); }

    /* Keys and mouse for the game. Depending on the platform they arrive at its own window or at
     * ours, so this looks at all of them. */
    bool eventFilter(QObject *target, QEvent *e) override
    {
        if (capturing && (e->type() == QEvent::KeyPress || e->type() == QEvent::ShortcutOverride)) {
            auto *k = static_cast<QKeyEvent *>(e);
            if (e->type() == QEvent::KeyPress && !k->isAutoRepeat())
                events.captured = code(k);
            e->accept();
            return true;
        }
        if (watching && (e->type() == QEvent::KeyPress || e->type() == QEvent::KeyRelease) && static_cast<QKeyEvent *>(e)->key() != Qt::Key_Escape) {
            auto *k = static_cast<QKeyEvent *>(e);
            if (!k->isAutoRepeat())
                useKey(code(k), e->type() == QEvent::KeyPress);
            e->accept();
            return true;
        }
        if (pages->currentWidget() == pads && e->type() == QEvent::KeyPress && target == windowHandle() && !static_cast<QKeyEvent *>(e)->isAutoRepeat())
            padsInput.enqueue({KeyUsed, 0, 0});
        if (edits && e->type() == QEvent::KeyPress && target == list) {
            int key = static_cast<QKeyEvent *>(e)->key();
            if (key == Qt::Key_Delete || key == Qt::Key_Backspace || key == Qt::Key_Escape) {
                answer = key == Qt::Key_Escape ? -2 : list->currentRow() + CLEAR;
                return true;
            }
        }
        if (e->type() == QEvent::KeyPress && target == list && pages->currentWidget() == chooser) {
            /* The arrows are for the pause menu in the desktop window. */
            int key = static_cast<QKeyEvent *>(e)->key();
            if (key == Qt::Key_Escape || (view && turns && (key == Qt::Key_Left || key == Qt::Key_Right))) {
                act(key == Qt::Key_Escape ? Back : key == Qt::Key_Left ? Left : Right);
                return true;
            }
        }
        if (!view || pages->currentWidget() != container)
            return false;
        if (menuOver) {
            if (e->type() == QEvent::KeyPress && target == view && static_cast<QKeyEvent *>(e)->key() != Qt::Key_Escape && !static_cast<QKeyEvent *>(e)->isAutoRepeat() && shortcut(static_cast<QKeyEvent *>(e)))
                return true;
            return (target == view || target == container) && menu->take(e);
        }
        switch (e->type()) {
        case QEvent::KeyPress:
        case QEvent::KeyRelease: {
            auto *k = static_cast<QKeyEvent *>(e);
            bool down = e->type() == QEvent::KeyPress;
            if ((target == view || target == windowHandle()) && down && !k->isAutoRepeat() && shortcut(k))
                return true;
            if (k->isAutoRepeat() || (down && k->modifiers() & (Qt::ControlModifier | Qt::AltModifier)))
                break;
            useKey(code(k), down);
            break;
        }
        case QEvent::FocusOut:
            /* releases would go elsewhere */
            if (target == view || target == this)
                releaseKeys();
            break;
        case QEvent::MouseMove:
        case QEvent::MouseButtonPress:
        case QEvent::MouseButtonRelease:
            if (target == view) {
                auto *m = static_cast<QMouseEvent *>(e);
                QPointF at = m->position() * view->devicePixelRatio();
                if (haveMouse) {
                    events.moved_x += qRound(at.x()) - qRound(lastMouse.x());
                    events.moved_y += qRound(at.y()) - qRound(lastMouse.y());
                }
                lastMouse = at;
                haveMouse = true;
                events.mouse_x = qRound(at.x());
                events.mouse_y = qRound(at.y());
                events.mouse_inside = true;
                events.mouse_left = m->buttons() & Qt::LeftButton;
                events.mouse_right = m->buttons() & Qt::RightButton;
            }
            break;
        case QEvent::Leave:
            if (target == view)
                events.mouse_inside = haveMouse = false;
            break;
        case QEvent::MouseButtonDblClick:
            if (target == view)
                events.mouse_left = true;
            break;
        case QEvent::DragEnter:
        case QEvent::Drop:
            if (target == view) {
                e->type() == QEvent::Drop ? dropEvent(static_cast<QDropEvent *>(e)) : dragEnterEvent(static_cast<QDragEnterEvent *>(e));
                return true;
            }
            break;
        default:
            break;
        }
        return false;
    }

    void changeEvent(QEvent *e) override
    {
        if (e->type() == QEvent::WindowStateChange) {
            menuBar()->setVisible(!isFullScreen() && !menu);
            QSignalBlocker quiet(full);
            full->setChecked(isFullScreen());
        }
        QMainWindow::changeEvent(e);
    }

private:
    static int code(const QKeyEvent *k) { return int(k->nativeVirtualKey()) == XK_Shift_R ? XK_Shift_R : k->key() == Qt::Key_Enter ? int(Qt::Key_Return) : k->key(); }

    /* Qt does not match the menu's shortcuts itself while the game's window has the keyboard, or
     * while the menu bar is hidden. */
    bool shortcut(QKeyEvent *k)
    {
        if (k->key() == Qt::Key_Escape && menu) {
            events.page = PAGE_MAIN;
            return true;
        }
        if (k->key() == Qt::Key_Escape && isFullScreen()) {
            full->setChecked(false);
            return true;
        }
        QKeySequence pressed(k->keyCombination());
        for (QAction *a : findChildren<QAction *>())
            if (a->isEnabled() && a->shortcuts().contains(pressed)) {
                a->trigger();
                return true;
            }
        return false;
    }

    void buildMenus()
    {
        QMenu *file = menuBar()->addMenu(T("&File"));
        file->addAction(QIcon::fromTheme("document-open"), T("&Open Game…"), QKeySequence::Open, this, [this] { chooseFile(); });
        file->addAction(QIcon::fromTheme("folder-new"), T("&Add Games Folder…"), this, [this] { chooseFolder(); });
        QAction *server = file->addAction(QIcon::fromTheme("network-server"), T("Add &Server…"), this, [] { addServer = true; });
        /* Not in the middle of a game */
        file->addAction(QIcon::fromTheme("network-workgroup"), T("&Netplay…"), QKeySequence("Ctrl+N"), this, [this] { netplay = pages->currentWidget() == library; });
        QAction *again = file->addAction(T("&Rescan"), QKeySequence("F5"), this, [this] { rescan = pages->currentWidget() == library; });
        connect(file, &QMenu::aboutToShow, this, [this, server, again] {
            server->setEnabled(pages->currentWidget() == library);
            again->setEnabled(pages->currentWidget() == library);
        });
        /* The shortcut works whether the menu was opened or not. */
        connect(file, &QMenu::aboutToHide, this, [again] { QTimer::singleShot(0, again, [again] { again->setEnabled(true); }); });
        file->addAction(T("Open &BIOS Folder"), this, [this] { QDesktopServices::openUrl(QUrl::fromLocalFile(biosFolder)); });
        file->addAction(QIcon::fromTheme("configure"), T("&Settings…"), QKeySequence("Ctrl+,"), this, [this] { settings(); });
        file->addSeparator();
        file->addAction(QIcon::fromTheme("application-exit"), T("&Quit"), QKeySequence("Ctrl+Q"), this, [] { events.quit = true; });
        QMenu *game = menuBar()->addMenu(T("&Game"));
        pause = game->addAction(QIcon::fromTheme("media-playback-pause"), T("&Pause"), QKeySequence("Ctrl+P"), this, [this] { events.paused = pause->isChecked(); });
        pause->setCheckable(true);
        connect(pause, &QAction::toggled, this, [](bool on) { events.paused = on; });
        reset = game->addAction(QIcon::fromTheme("view-refresh"), T("&Reset"), QKeySequence("Ctrl+R"), this, [this] {
            releaseKeys();
            QMessageBox ask(QMessageBox::Question, "ReallyFriendlyEmulator", T("Reset the game? Unsaved progress will be lost."), QMessageBox::Cancel, this);
            QPushButton *yes = ask.addButton(T("Reset"), QMessageBox::AcceptRole);
            ask.setDefaultButton(QMessageBox::Cancel);
            ask.exec();
            events.reset |= ask.clickedButton() == yes;
        });
        gamepads = game->addAction(QIcon::fromTheme("input-gaming"), T("&Gamepads…"), QKeySequence("Ctrl+G"), this, [] { events.gamepads = true; });
        game->addSeparator();
        auto page = [&](const char *icon, const char *text, const char *keys, int number) {
            pausePages << game->addAction(QIcon::fromTheme(icon), text, QKeySequence(keys), this, [number] { events.page = number; });
        };
        page("document-save", T("&Save State…"), "Ctrl+S", PAGE_SAVE);
        page("document-revert", T("&Load State…"), "Ctrl+L", PAGE_LOAD);
        game->addSeparator();
        page("configure", T("&Core Options…"), "", PAGE_OPTIONS);
        page("video-display", T("S&hader…"), "", PAGE_SHADERS);
        page("video-television", T("Ca&ble…"), "", PAGE_CABLE);
        page("video-display", "", "", PAGE_DUAL);
        dual = pausePages.last();
        dual->setVisible(false);
        page("games-achievements", T("&Achievements…"), "", PAGE_ACHIEVEMENTS);
        QAction *achievements = pausePages.last();
        connect(game, &QMenu::aboutToShow, achievements, [achievements] {
            QJsonObject now = storedOptions();
            achievements->setVisible(now["achievements"].toBool() && !now["account"].toString().isEmpty());
        });
        page("application-pdf", T("Ma&nual…"), "", PAGE_MANUAL);
        QMenu *viewMenu = menuBar()->addMenu(T("&View"));
        full = viewMenu->addAction(QIcon::fromTheme("view-fullscreen"), T("&Full Screen"));
        full->setShortcuts({QKeySequence("F11"), QKeySequence("Alt+Return")});
        full->setCheckable(true);
        connect(full, &QAction::toggled, this, [this](bool on) { on ? showFullScreen() : showNormal(); });
        /* Not in the middle of a game */
        QAction *big = viewMenu->addAction(QIcon::fromTheme("input-gaming"), T("&Big Picture Mode"), this, [this] { events.big_picture = pages->currentWidget() == library; });
        connect(viewMenu, &QMenu::aboutToShow, big, [this, big] { big->setEnabled(pages->currentWidget() == library); });
    }

    /* What takes how much room. Clicking a part of the bar with games in it lists them. */
    void diskUsage(QWidget *parent)
    {
        QDialog d(parent);
        d.setWindowTitle(T("Disk Usage"));
        d.resize(620, 520);
        auto *summary = new QLabel;
        auto *bar = new UsageBar;
        auto *parts = new QTreeWidget, *games = new QTreeWidget;
        for (QTreeWidget *list : {parts, games}) {
            list->setRootIsDecorated(false);
            list->setUniformRowHeights(true);
            list->header()->setStretchLastSection(false);
        }
        parts->setHeaderHidden(true);
        parts->setColumnCount(2);
        games->setHeaderLabels({T("Game"), T("About"), T("Size")});
        games->setSelectionMode(QAbstractItemView::ExtendedSelection);
        for (QTreeWidget *list : {parts, games}) {
            list->header()->setSectionResizeMode(QHeaderView::ResizeToContents);
            list->header()->setSectionResizeMode(0, QHeaderView::Stretch);
        }
        auto *title = new QLabel;
        auto *remove = new QPushButton(T("Delete Copy")), *unkeep = new QPushButton(T("Move to Cache"));
        remove->setToolTip(T("The file on the server is not affected"));
        unkeep->setToolTip(T("May be removed when the cache is full"));
        QJsonArray all;
        /* Of save data and manuals there may be no other copy. */
        auto isOwn = [&] { return parts->indexOfTopLevelItem(parts->currentItem()) > 1; };
        auto fill = [&](int part) {
            games->clear();
            QJsonObject o = all[part].toObject();
            bool lists = o["games"].isArray();
            title->setText(lists ? o["name"].toString() : o["name"].toString() + ": " + o["note"].toString());
            for (const QJsonValue &v : o["games"].toArray()) {
                auto *item = new QTreeWidgetItem(games, {v["name"].toString(), v["about"].toString(), v["size"].toString()});
                item->setData(0, Qt::UserRole, v["file"].toString());
                item->setData(0, Qt::UserRole + 1, v["files"].toString());
                item->setToolTip(0, v["files"].toString());
                item->setTextAlignment(2, Qt::AlignRight | Qt::AlignVCenter);
            }
            games->setVisible(lists);
            remove->setVisible(lists);
            remove->setText(part > 1 ? T("Delete...") : T("Delete Copy"));
            remove->setToolTip(part > 1 ? "" : T("The file on the server is not affected"));
            unkeep->setVisible(lists && part == 1);
            bar->select(part);
        };
        auto load = [&](bool copiesOnly) {
            QGuiApplication::setOverrideCursor(Qt::WaitCursor);
            char *text = rfe_disk_usage(copiesOnly);
            QGuiApplication::restoreOverrideCursor();
            QJsonObject usage = QJsonDocument::fromJson(text).object();
            rfe_free(text);
            all = usage["parts"].toArray();
            summary->setText(usage["summary"].toString());
            int row = std::max(0, parts->indexOfTopLevelItem(parts->currentItem()));
            QSignalBlocker quiet(parts);
            parts->clear();
            for (const QJsonValue &v : all) {
                auto *item = new QTreeWidgetItem(parts, {v["name"].toString(), v["size"].toString()});
                QPixmap key(16, 16);
                key.fill(QColor(v["colour"].toString()));
                item->setIcon(0, key);
                item->setTextAlignment(1, Qt::AlignRight | Qt::AlignVCenter);
            }
            bar->set(all);
            parts->setCurrentItem(parts->topLevelItem(row));
            fill(row);
        };
        connect(parts, &QTreeWidget::currentItemChanged, &d, [&](QTreeWidgetItem *now) { if (now) fill(parts->indexOfTopLevelItem(now)); });
        bar->clicked = [&](int part) { parts->setCurrentItem(parts->topLevelItem(part)); };
        auto act = [&](bool keepsNoLonger) {
            QStringList problems, files;
            for (QTreeWidgetItem *item : games->selectedItems())
                files << item->data(0, Qt::UserRole + 1).toString();
            if (isOwn() && QMessageBox::question(&d, T("Disk Usage"), QString(T("Delete permanently?")) + "\n\n" + files.join('\n'), QMessageBox::Yes | QMessageBox::Cancel, QMessageBox::Cancel) != QMessageBox::Yes)
                return;
            for (QTreeWidgetItem *item : games->selectedItems())
                if (char *problem = rfe_disk_remove(item->data(0, Qt::UserRole).toString().toLatin1(), keepsNoLonger)) {
                    problems << item->text(0) + ": " + QString::fromUtf8(problem);
                    rfe_free(problem);
                }
            load(true);
            if (!problems.isEmpty())
                QMessageBox::warning(&d, T("Disk Usage"), problems.join('\n'));
        };
        connect(remove, &QPushButton::clicked, &d, [&] { act(false); });
        connect(unkeep, &QPushButton::clicked, &d, [&] { act(true); });
        auto enable = [&] {
            auto chosen = games->selectedItems();
            /* Folders of cores hold more than saves. */
            remove->setEnabled(!chosen.isEmpty() && std::none_of(chosen.begin(), chosen.end(), [](QTreeWidgetItem *i) { return i->data(0, Qt::UserRole).toString().isEmpty(); }));
            unkeep->setEnabled(remove->isEnabled());
        };
        connect(games, &QTreeWidget::itemSelectionChanged, &d, enable);
        enable();
        auto *buttons = new QDialogButtonBox(QDialogButtonBox::Close);
        connect(buttons, &QDialogButtonBox::rejected, &d, &QDialog::reject);
        buttons->addButton(remove, QDialogButtonBox::ActionRole);
        buttons->addButton(unkeep, QDialogButtonBox::ActionRole);
        for (QPushButton *b : {remove, unkeep})
            b->setAutoDefault(false);
        auto *whole = new QVBoxLayout(&d);
        whole->addWidget(summary);
        whole->addWidget(bar);
        whole->addWidget(parts, 3);
        whole->addWidget(title);
        whole->addWidget(games, 4);
        whole->addWidget(buttons);
        title->setWordWrap(true);
        load(false);
        d.exec();
    }

public:
    /* A game's save data and states. chosen: a state?, its group and line, if true is returned */
    bool saves(const QString &name, const QString &problem, int *chosen)
    {
        QDialog d(this);
        d.setWindowTitle(name + " - " + T("Saved Data"));
        d.resize(900, 520);
        auto *whole = new QVBoxLayout(&d);
        if (!problem.isEmpty()) {
            auto *label = new QLabel(problem);
            label->setWordWrap(true);
            whole->addWidget(label);
        }
        auto *tabs = new QTabWidget;
        whole->addWidget(tabs);
        QJsonArray all;
        std::function<void()> load;
        QTreeWidget *trees[2];
        for (int states = 0; states < 2; states++) {
            auto *page = new QWidget;
            auto *across = new QHBoxLayout(page);
            auto *tree = trees[states] = new QTreeWidget;
            tree->setHeaderLabels({T("Name"), T("Size"), T("Last Changed"), states ? T("Core") : QString()});
            tree->header()->setSectionResizeMode(QHeaderView::ResizeToContents);
            tree->header()->setSectionResizeMode(0, QHeaderView::Stretch);
            tree->header()->setStretchLastSection(false);
            if (states)
                tree->setIconSize({64, 48});
            across->addWidget(tree, 1);
            auto *side = new QVBoxLayout;
            across->addLayout(side);
            auto *picture = new QLabel;
            picture->setFixedWidth(240);
            picture->setAlignment(Qt::AlignCenter);
            picture->setVisible(states);
            auto *about = new QLabel;
            about->setFixedWidth(240);
            about->setWordWrap(true);
            about->setTextInteractionFlags(Qt::TextSelectableByMouse);
            side->addWidget(picture);
            side->addWidget(about);
            side->addStretch();
            auto *launch = new QPushButton(states ? T("Launch and Load") : T("Launch"));
            auto *copy = new QPushButton(T("Copy To…"));
            auto *remove = new QPushButton(T("Delete…"));
            for (QPushButton *b : {launch, copy, remove}) {
                b->setAutoDefault(false);
                side->addWidget(b);
            }
            copy->setVisible(!states);
            tabs->addTab(page, states ? T("Save States") : T("Save Data"));
            auto of = [&all, states](const QTreeWidgetItem *item) {
                return item && item->parent() ? all.at(item->data(0, Qt::UserRole).toInt())[states ? "states" : "slots"][item->data(0, Qt::UserRole + 1).toInt()].toObject() : QJsonObject();
            };
            auto place = [](const QTreeWidgetItem *item) { return QPair<int, int>(item->data(0, Qt::UserRole).toInt(), item->data(0, Qt::UserRole + 1).toInt()); };
            auto called = [&all](QPair<int, int> at) { return all.at(at.first)["name"].toString() + ": " + all.at(at.first)["slots"][at.second]["name"].toString(); };
            auto change = [&, states](QPair<int, int> from, QPair<int, int> to) {
                char *failed = rfe_saves_change(states, from.first, from.second, to.first, to.second);
                QString why = QString::fromUtf8(failed);
                if (failed)
                    rfe_free(failed);
                load();
                if (!why.isEmpty())
                    QMessageBox::warning(&d, T("Saved Data"), why);
            };
            auto agrees = [&d](const QString &question, const QString &yes) {
                QMessageBox ask(QMessageBox::Question, T("Saved Data"), question, QMessageBox::Cancel, &d);
                QPushButton *button = ask.addButton(yes, QMessageBox::AcceptRole);
                ask.setDefaultButton(QMessageBox::Cancel);
                ask.exec();
                return ask.clickedButton() == button;
            };
            auto select = [=] {
                QJsonObject now = of(tree->currentItem());
                about->setText(now["about"].toString());
                QPixmap thumbnail(now["picture"].toString());
                picture->setPixmap(thumbnail.isNull() ? thumbnail : thumbnail.scaled(240, 240, Qt::KeepAspectRatio, Qt::SmoothTransformation));
                bool used = states ? !now.isEmpty() : now["used"].toBool();
                launch->setEnabled(!now.isEmpty());
                copy->setEnabled(used);
                remove->setEnabled(used);
            };
            connect(tree, &QTreeWidget::currentItemChanged, &d, select);
            auto start = [=, &d] {
                if (!of(tree->currentItem()).isEmpty()) {
                    auto at = place(tree->currentItem());
                    chosen[0] = states, chosen[1] = at.first, chosen[2] = at.second;
                    d.accept();
                }
            };
            connect(launch, &QPushButton::clicked, &d, start);
            connect(tree, &QTreeWidget::itemDoubleClicked, &d, start);
            connect(copy, &QPushButton::clicked, &d, [=, &all, &d] {
                auto from = place(tree->currentItem());
                QMenu menu(&d);
                for (int g = 0; g < all.size(); g++) {
                    menu.addSection(all.at(g)["name"].toString());
                    QJsonArray slots_ = all.at(g)["slots"].toArray();
                    for (int s = 0; s < slots_.size(); s++) {
                        QString about = slots_.at(s)["used"].toBool() ? slots_.at(s)["size"].toString() + ", " + slots_.at(s)["date"].toString() : slots_.at(s)["size"].toString();
                        QAction *a = menu.addAction(slots_.at(s)["name"].toString() + "\t" + about);
                        a->setData(QPoint(g, s));
                        a->setEnabled(qMakePair(g, s) != from);
                    }
                }
                QAction *picked = menu.exec(copy->mapToGlobal(QPoint(0, copy->height())));
                if (!picked)
                    return;
                QPair<int, int> to(picked->data().toPoint().x(), picked->data().toPoint().y());
                bool over = all.at(to.first)["slots"][to.second]["used"].toBool();
                QString question = QString(T("Copy save data?\nFrom %1\nTo %2")).arg(called(from), called(to));
                if (over)
                    question += QString("\n") + T("The save data there is overwritten. This cannot be undone.");
                if (agrees(question, over ? T("Overwrite") : T("Copy")))
                    change(from, to);
            });
            connect(remove, &QPushButton::clicked, &d, [=] {
                auto at = place(tree->currentItem());
                QString what = described(of(tree->currentItem()), tree->currentItem());
                if (agrees(QString(states ? T("Delete save state?\n%1\nThis cannot be undone.") : T("Delete save data?\n%1\nThis cannot be undone.")).arg(what), T("Delete")))
                    change(at, {-1, -1});
            });
            select();
        }
        load = [&] {
            char *text = rfe_saves();
            all = QJsonDocument::fromJson(text).array();
            rfe_free(text);
            for (int states = 0; states < 2; states++) {
                QTreeWidget *tree = trees[states];
                QVariant group, line;
                if (tree->currentItem())
                    group = tree->currentItem()->data(0, Qt::UserRole), line = tree->currentItem()->data(0, Qt::UserRole + 1);
                tree->clear();
                QTreeWidgetItem *now = nullptr;
                for (int g = 0; g < all.size(); g++) {
                    QJsonArray lines = all.at(g)[states ? "states" : "slots"].toArray();
                    if (lines.isEmpty())
                        continue;
                    auto *head = new QTreeWidgetItem(tree, {all.at(g)["name"].toString()});
                    head->setFirstColumnSpanned(true);
                    head->setFlags(Qt::ItemIsEnabled);
                    QFont bold = tree->font();
                    bold.setBold(true);
                    head->setFont(0, bold);
                    for (int i = 0; i < lines.size(); i++) {
                        QJsonObject o = lines.at(i).toObject();
                        auto *item = new QTreeWidgetItem(head, {o["name"].toString(), o["size"].toString(), o["date"].toString(), states ? o["core"].toString() : o["launch"].toBool() ? T("Used by Launch") : QString()});
                        item->setData(0, Qt::UserRole, g);
                        item->setData(0, Qt::UserRole + 1, i);
                        if (states)
                            item->setIcon(0, QIcon(o["picture"].toString()));
                        else if (!o["used"].toBool())
                            for (int c = 0; c < 4; c++)
                                item->setForeground(c, palette().brush(QPalette::Disabled, QPalette::Text));
                        if (!now || (group == g && line == i))
                            now = item;
                    }
                }
                tree->expandAll();
                tree->setCurrentItem(now);
            }
        };
        load();
        auto *buttons = new QDialogButtonBox(QDialogButtonBox::Close);
        connect(buttons, &QDialogButtonBox::rejected, &d, &QDialog::reject);
        whole->addWidget(buttons);
        return d.exec() == QDialog::Accepted;
    }

    static QString described(const QJsonObject &of, const QTreeWidgetItem *item) { return item->parent()->text(0) + ": " + of["name"].toString() + " (" + of["size"].toString() + ", " + of["date"].toString() + ")"; }

private:
    /* Asks for username and password, until they are right or the user gives up. */
    void signIn(QWidget *parent)
    {
        QDialog d(parent);
        d.setWindowTitle(T("Sign in to RetroAchievements"));
        auto *user = new QLineEdit, *password = new QLineEdit;
        user->setMinimumWidth(260);
        auto *problem = new QLabel;
        problem->setWordWrap(true);
        problem->hide();
        auto *buttons = new QDialogButtonBox(QDialogButtonBox::Ok | QDialogButtonBox::Cancel);
        QPushButton *ok = buttons->button(QDialogButtonBox::Ok);
        ok->setText(T("Sign In"));
        auto *form = new QFormLayout(&d);
        form->addRow(T("Username:"), user);
        form->addRow(T("Password:"), password);
        form->addRow(problem);
        form->addRow(buttons);
        connect(buttons, &QDialogButtonBox::rejected, &d, &QDialog::reject);
        connect(buttons, &QDialogButtonBox::accepted, &d, [&] {
            if (user->text().trimmed().isEmpty() || password->text().isEmpty())
                return;
            d.setEnabled(false);
            ok->setText(T("Signing in..."));
            QByteArray name = user->text().toUtf8(), secret = password->text().toUtf8();
            QString error;
            std::unique_ptr<QThread> thread(QThread::create([&] { error = taken(rfe_sign_in(name.constData(), secret.constData())); }));
            QEventLoop wait;
            connect(thread.get(), &QThread::finished, &wait, &QEventLoop::quit);
            thread->start();
            wait.exec(QEventLoop::ExcludeUserInputEvents);
            thread->wait();
            d.setEnabled(true);
            ok->setText(T("Sign In"));
            if (error.isEmpty())
                return d.accept();
            problem->setText(error);
            problem->show();
            password->clear();
            password->setFocus();
        });
        d.exec();
    }

public:
    void settings()
    {
        QDialog d(this);
        d.setWindowTitle(T("Settings"));
        auto *buttons = new QDialogButtonBox(QDialogButtonBox::Save | QDialogButtonBox::Cancel);
        connect(buttons, &QDialogButtonBox::accepted, &d, &QDialog::accept);
        connect(buttons, &QDialogButtonBox::rejected, &d, &QDialog::reject);
        auto *list = new QListWidget;
        list->addItems(gameFolders);
        list->setMaximumHeight(110);
        auto *more = new QPushButton(T("Add…")), *less = new QPushButton(T("Remove"));
        QStringList added, removed;
        connect(more, &QPushButton::clicked, &d, [&] {
            QString path = QFileDialog::getExistingDirectory(&d, T("Add Games Folder"), lastFolder);
            if (!path.isEmpty() && list->findItems(path, Qt::MatchExactly).isEmpty()) {
                list->addItem(path);
                added << path;
            }
        });
        less->setEnabled(false);
        connect(list, &QListWidget::currentRowChanged, less, [less](int row) { less->setEnabled(row >= 0); });
        connect(less, &QPushButton::clicked, &d, [&] {
            std::unique_ptr<QListWidgetItem> item(list->takeItem(list->currentRow()));
            if (item && !added.removeOne(item->text()))
                removed << item->text();
        });
        auto *side = new QVBoxLayout;
        side->addWidget(more);
        side->addWidget(less);
        side->addStretch();
        auto *where = new QHBoxLayout;
        where->addWidget(list);
        where->addLayout(side);
        auto *tabs = new QTabWidget;
        tabs->setUsesScrollButtons(false); /* so that it is as wide as they are */
        auto tab = [&](const char *name) {
            auto *page = new QWidget;
            tabs->addTab(page, name);
            return new QFormLayout(page);
        };
        QFormLayout *form = tab(T("Library"));
        form->addRow(T("Games folders:"), where);
        auto *scan = new QCheckBox(T("Rescan on startup"));
        scan->setChecked(scanAtStart);
        form->addRow("", scan);
        auto *title = new QLabel("<b>" + QString(T("Server cache")) + "</b>");
        form->addRow(title);
        auto size = [&](const char *name, double now, int decimals, const char *unit, const char *tip) {
            auto *box = new SizeBox;
            box->setDecimals(decimals);
            box->setRange(0, 9999);
            box->unit = unit;
            box->setValue(now);
            box->setToolTip(tip);
            form->addRow(name, box);
            return box;
        };
        auto *cache = size(T("Size:"), cacheSize, 1, " GiB", T("Remote games are cached on launch. Least recently played games are removed first."));
        cache->setSpecialValueText(T("Off (one game at a time)"));
        auto *reserve = size(T("Small ROM reserve:"), reserveSize, 0, " MiB", T("Not available to larger games. At most half of the cache."));
        auto *small = size(T("Small game limit:"), smallSize, 3, " MiB", "");
        auto *share = new QLabel;
        auto count = [share, small] {
            auto fits = std::count_if(cachedGames.begin(), cachedGames.end(), [small](double s) { return s < small->value(); });
            share->setText(cachedGames.isEmpty() ? QString(T("Cache is empty")) : QString(T("{count} of {all} cached games")).replace("{count}", QString::number(fits)).replace("{all}", QString::number(cachedGames.size())));
        };
        connect(small, &QDoubleSpinBox::valueChanged, share, count);
        count();
        form->addRow("", share);
        auto *disk = new QPushButton(T("Disk &Usage…"));
        /* Not in the middle of a game, which may be one of the copies */
        disk->setEnabled(pages->currentWidget() == library);
        connect(disk, &QPushButton::clicked, &d, [&] { diskUsage(&d); });
        auto *beside = new QHBoxLayout;
        beside->addWidget(disk);
        beside->addStretch();
        form->addRow("", beside);
        QJsonObject before = storedOptions();
        auto check = [&](const char *key, const char *name, const char *tip) {
            auto *box = new QCheckBox(name);
            box->setChecked(before[key].toBool());
            box->setToolTip(tip);
            form->addRow("", box);
            return box;
        };
        form = tab(T("Emulation"));
        /* For each console: its id, and where its layout and ratio are chosen */
        QList<std::tuple<QString, QComboBox *, QComboBox *>> screens;
        for (const QJsonValue &console : before["dual screens"].toArray()) {
            auto *layout = new QComboBox, *ratio = new QComboBox;
            for (const QJsonValue &one : before["layouts"].toArray()) {
                layout->addItem(one[1].toString(), one[0].toString());
                layout->setItemData(layout->count() - 1, one[2].toString(), Qt::ToolTipRole);
            }
            layout->setCurrentIndex(std::max(0, layout->findData(console[2].toString())));
            for (const QJsonValue &one : before["ratios"].toArray())
                ratio->addItem(one.toString());
            ratio->setCurrentIndex(std::max(0, ratio->findText(console[3].toString())));
            ratio->setToolTip(T("Size of the console's upper screen to its lower one"));
            auto fits = [layout, ratio, all = before["with ratio"].toArray()] {
                ratio->setEnabled(all.contains(layout->currentData().toString()));
                layout->setToolTip(layout->currentData(Qt::ToolTipRole).toString());
            };
            connect(layout, &QComboBox::currentIndexChanged, ratio, fits);
            fits();
            form->addRow(new QLabel("<b>" + QString(T("Dual Screen")) + ": " + console[1].toString().toHtmlEscaped() + "</b>"));
            form->addRow(T("Layout:"), layout);
            form->addRow(T("Size ratio:"), ratio);
            screens.append({console[0].toString(), layout, ratio});
        }
        form->addRow(new QLabel("<b>" + QString(T("Play")) + "</b>"));
        auto *far = new QSpinBox;
        far->setRange(5, 95);
        far->setSingleStep(5);
        far->setSuffix("%");
        far->setValue(before["dead zone"].toInt());
        far->setToolTip(T("How far a stick is pushed to press a button, such as a C button"));
        form->addRow(T("Stick deadzone for buttons:"), far);
        auto *fps = check("fps", T("Show FPS"), T("Frames per second during play"));
        auto *popping = check("popping", T("Mask audio popping"), T("Slows the sound slightly when a game lags"));
        form = tab(T("User Interface"));
        auto *confirm = new QComboBox;
        confirm->addItem(T("Auto"), "auto");
        confirm->addItem(T("Circle"), "circle");
        confirm->addItem(T("Cross"), "cross");
        confirm->setCurrentIndex(std::max(0, confirm->findData(before["confirm"].toString())));
        confirm->setToolTip(T("The other button cancels. Auto: Cross on PS5, and on older ones Circle in East Asia"));
        form->addRow(T("PlayStation gamepad confirm:"), confirm);
        form = tab(T("Suspend Menu"));
        auto *hold = new QComboBox;
        for (int seconds : {0, 1, 2, 3, 5})
            hold->addItem(seconds ? QString(T("{n} s")).replace("{n}", QString::number(seconds)) : QString(T("Off")), seconds);
        int seconds = before["hold"].toInt();
        if (hold->findData(seconds) < 0)
            hold->addItem(QString(T("{n} s")).replace("{n}", QString::number(seconds)), seconds);
        hold->setCurrentIndex(hold->findData(seconds));
        form->addRow(T("Hold Select + Start:"), hold);
        auto *guide = check("guide", T("Guide button"), T("Unavailable in some contexts."));
        auto *grips = check("grips", T("R4+L4"), T("Press R4+L4 simultaneously (N/A on many gamepads)"));
        auto *focus = check("focus", T("On focus loss (Big Picture)"), T("When the Steam overlay or another window opens"));
        auto *unplug = new QComboBox;
        unplug->addItem(T("Off"), "off");
        unplug->addItem(T("Single Player"), "single");
        unplug->addItem(T("Always"), "always");
        unplug->setCurrentIndex(std::max(0, unplug->findData(before["unplug"].toString())));
        unplug->setToolTip(T("Suspend automatically when one (or all) gamepads disconnect"));
        form->addRow(T("On gamepad disconnect:"), unplug);
        form = tab(T("HTTP Gamepad"));
        QJsonObject web = before["web"].toObject();
        auto *webOn = new QCheckBox(T("HTTP gamepad"));
        webOn->setChecked(web["on"].toBool());
        webOn->setToolTip(T("A page for browsers in the network, found with the QR code in the gamepad setup"));
        form->addRow("", webOn);
        auto *port = new QSpinBox;
        port->setRange(1, 65535);
        port->setGroupSeparatorShown(false);
        port->setValue(web["port"].toInt());
        form->addRow(T("Port:"), port);
        /* What is chosen in the list stands for something; else it is what was typed. */
        auto *host = new QComboBox;
        host->setEditable(true);
        host->setInsertPolicy(QComboBox::NoInsert);
        host->setMinimumWidth(280);
        for (const QJsonValue &one : before["web hosts"].toArray()) {
            host->addItem(one[1].toString(), one[0]);
            host->setItemData(host->count() - 1, one[2].toString(), Qt::ToolTipRole);
        }
        auto hostNow = [host] {
            QString text = host->currentText().trimmed();
            int at = host->findText(text, Qt::MatchExactly | Qt::MatchCaseSensitive);
            return at >= 0 ? host->itemData(at).toJsonValue() : QJsonValue(QJsonArray{text.isEmpty() ? "" : "typed", text});
        };
        QJsonValue hostBefore = web["host"];
        int hostAt = -1;
        for (int i = 0; i < host->count(); i++)
            if (host->itemData(i).toJsonValue() == hostBefore)
                hostAt = i;
        if (hostAt < 0 && hostBefore[0].toString() == "interface") {
            host->addItem(QString(T("{name} - no address")).replace("{name}", hostBefore[1].toString()), hostBefore);
            hostAt = host->count() - 1;
        }
        host->setCurrentIndex(hostAt);
        if (hostAt < 0)
            host->setEditText(hostBefore[1].toString());
        host->lineEdit()->setPlaceholderText(host->itemText(0));
        host->setToolTip(T("Choose one, or enter a name or an address"));
        auto *works = new QLabel;
        auto *hostRow = new QHBoxLayout;
        hostRow->addWidget(host, 1);
        hostRow->addWidget(works);
        form->addRow(T("Hostname:"), hostRow);
        auto choice = [&](const char *key, const char *all, const char *name, const char *tip) {
            auto *box = new QComboBox;
            for (const QJsonValue &one : before[all].toArray()) {
                box->addItem(one[1].toString(), one[0].toVariant());
                if (one[0] == web[key])
                    box->setCurrentIndex(box->count() - 1);
            }
            box->setToolTip(tip);
            form->addRow(name, box);
            return box;
        };
        auto *display = choice("display", "web displays", T("Connection display:"), T("In the gamepad setup"));
        auto *scale = choice("scale", "web scales", T("Stream scale:"), T("Size of the game's picture on the page, compared to the core's"));
        auto *rate = choice("rate", "web rates", T("Stream frame rate:"), T("How many of the game's frames are skipped"));
        auto webNow = [=] {
            return QJsonObject{{"on", webOn->isChecked()}, {"port", port->value()}, {"host", hostNow()}, {"display", display->currentData().toString()},
                               {"scale", scale->currentData().toInt()}, {"rate", rate->currentData().toString()}};
        };
        auto *trouble = new QLabel;
        trouble->setWordWrap(true);
        trouble->setStyleSheet("color: #e03c3c");
        form->addRow("", trouble);
        /* Only what is stored can be tried. */
        auto tryOut = [=] {
            QJsonObject now = webNow(), state;
            if (now["on"].toBool() && now["on"] == web["on"] && now["port"] == web["port"] && now["host"] == web["host"])
                state = QJsonDocument::fromJson(taken(rfe_web_state()).toUtf8()).object();
            trouble->setText(state["problem"].toString());
            QJsonValue ok = state["works"];
            works->setText(!ok.isBool() ? "" : ok.toBool() ? "<b style='color: #2eaf4a'>" + QString(T("OK")) + "</b>" : "<b style='color: #e03c3c'>\u2716</b>");
            works->setToolTip(ok.isBool() && !ok.toBool() ? T("Not found at this address") : "");
        };
        auto *again = new QTimer(&d);
        connect(again, &QTimer::timeout, &d, tryOut);
        again->start(300);
        tryOut();
        form = tab(T("Integrations"));
        form->addRow(new QLabel("<b>RetroAchievements</b>"));
        auto *enabled = check("achievements", T("Achievements"), T("Unlock achievements while playing"));
        auto *account = new QLabel;
        auto *sign = new QPushButton;
        auto *who = new QHBoxLayout;
        who->addWidget(account, 1);
        who->addWidget(sign);
        form->addRow(T("Account:"), who);
        auto showAccount = [=] {
            QString user = storedOptions()["account"].toString();
            account->setText(user.isEmpty() ? QString(T("Not signed in")) : user);
            sign->setText(user.isEmpty() ? T("Sign In…") : T("Sign Out"));
            return !user.isEmpty();
        };
        showAccount();
        connect(sign, &QPushButton::clicked, &d, [&, showAccount] {
            if (!showAccount())
                signIn(&d);
            else if (QString error = taken(rfe_sign_out()); !error.isEmpty())
                QMessageBox::warning(&d, "ReallyFriendlyEmulator", error);
            showAccount();
        });
        auto *hardcore = check("hardcore", T("Hardcore mode"), T("Disables Load State. Turning it on restarts the game"));
        auto *indicators = check("indicators", T("Indicators"), T("Challenges, progress and leaderboard timers during play"));
        for (QCheckBox *box : {hardcore, indicators}) {
            box->setEnabled(enabled->isChecked());
            connect(enabled, &QCheckBox::toggled, box, &QWidget::setEnabled);
        }
        auto secret = [&](const char *key, const char *name, const char *from) {
            auto *edit = new QLineEdit(before[key].toString());
            edit->setMinimumWidth(320);
            auto *help = new QLabel(from);
            help->setOpenExternalLinks(true);
            form->addRow(name, edit);
            form->addRow("", help);
            return edit;
        };
        auto *retro = secret("retroachievements key", T("API Key:"), T("Web API key from <a href=\"https://retroachievements.org/settings\">retroachievements.org/settings</a>"));
        form->addRow(new QLabel("<b>Romhack Plaza</b>"));
        auto *plaza = secret("plaza key", T("API Key:"), T("API key from <a href=\"https://romhackplaza.org\">romhackplaza.org</a> &gt; Settings &gt; API Keys"));
        form->addRow(new QLabel("<b>ScreenScraper</b>"));
        auto *scraper = secret("scraper key", T("API Key:"), T("Developer ID and password from <a href=\"https://www.screenscraper.fr\">screenscraper.fr</a>. Format: id:password"));
        int integrations = tabs->count() - 1;
        form = tab(T("Updates"));
        form->addRow(new QLabel(QString(T("Version {version}")).replace("{version}", before["version"].toString())));
        auto *updates = check("check updates", T("Check on startup"), T("Downloads updates and installs them on the next startup"));
        auto *lookNow = new QPushButton(T("Check now"));
        auto *found = new QLabel(before["no updates"].toString());
        found->setWordWrap(true);
        lookNow->setEnabled(before["no updates"].isNull());
        updates->setEnabled(before["no updates"].isNull());
        auto *discard = new QPushButton;
        discard->setToolTip(T("Deletes the download. A later check can find it again"));
        auto seeWaiting = [discard] {
            QString version = taken(rfe_update_waiting());
            discard->setText(QString(T("Discard version {version}")).replace("{version}", version));
            discard->setVisible(!version.isEmpty());
        };
        connect(discard, &QPushButton::clicked, &d, [=] {
            rfe_update_discard();
            found->clear();
            seeWaiting();
        });
        auto *asked = new QTimer(&d);
        connect(asked, &QTimer::timeout, &d, [=] {
            if (QString text = taken(rfe_update_state()); !text.isEmpty()) {
                asked->stop();
                found->setText(text);
                lookNow->setEnabled(true);
                seeWaiting();
            }
        });
        connect(lookNow, &QPushButton::clicked, &d, [=] {
            lookNow->setEnabled(false);
            found->setText(T("Checking for updates"));
            taken(rfe_update_state()); /* of an earlier dialog */
            rfe_update_check();
            asked->start(200);
        });
        auto *looking = new QHBoxLayout;
        looking->addWidget(lookNow);
        looking->addWidget(discard);
        seeWaiting();
        looking->addStretch();
        form->addRow("", looking);
        form->addRow("", found);
        auto *whole = new QVBoxLayout(&d);
        whole->addWidget(tabs);
        if (toIntegrations)
            tabs->setCurrentIndex(integrations);
        if (toIntegrations)
            QTimer::singleShot(0, plaza, [plaza] { plaza->setFocus(); });
        whole->addWidget(buttons);
        if (d.exec() == QDialog::Accepted) {
            addFolder = QFile::encodeName(added.join('\n'));
            removeFolder = QFile::encodeName(removed.join('\n'));
            if (cache->value() != cacheSize || reserve->value() != reserveSize || small->value() != smallSize) {
                newCacheSize = cacheSize = cache->value();
                reserveSize = reserve->value();
                smallSize = small->value();
            }
            if (scan->isChecked() != scanAtStart)
                newScanAtStart = scanAtStart = scan->isChecked();
            QJsonObject placed;
            for (const auto &[console, layout, ratio] : screens)
                placed[console] = QJsonArray{layout->currentData().toString(), ratio->currentText()};
            QJsonObject now{{"achievements", enabled->isChecked()}, {"hardcore", hardcore->isChecked()}, {"indicators", indicators->isChecked()},
                            {"hold", hold->currentData().toInt()}, {"guide", guide->isChecked()}, {"grips", grips->isChecked()}, {"focus", focus->isChecked()},
                            {"unplug", unplug->currentData().toString()}, {"fps", fps->isChecked()}, {"popping", popping->isChecked()}, {"confirm", confirm->currentData().toString()},
                            {"check updates", updates->isChecked()}, {"dual screens", placed}, {"dead zone", far->value()},
                            {"retroachievements key", retro->text().trimmed()}, {"plaza key", plaza->text().trimmed()}, {"scraper key", scraper->text().trimmed()},
                            {"web", webNow()}};
            if (QString error = taken(rfe_set_options(QJsonDocument(now).toJson().constData())); !error.isEmpty())
                QMessageBox::warning(this, "ReallyFriendlyEmulator", error);
        }
        releaseKeys();
    }

private:
    void chooseFile()
    {
        QString path = QFileDialog::getOpenFileName(this, T("Open Game"), lastFolder);
        if (!path.isEmpty())
            openPath = QFile::encodeName(path);
    }

    void chooseFolder()
    {
        QString path = QFileDialog::getExistingDirectory(this, T("Add Games Folder"), lastFolder);
        if (!path.isEmpty())
            addFolder = QFile::encodeName(path);
    }

public:
    QString biosFolder, lastFolder, buttonText;
    QList<QAction *> pausePages;
    QAction *dual; /* only there for consoles with several screens */
};

MainWindow *window;

QString str(const char *s) { return QString::fromUtf8(s); }

bool heldBack = false; /* An older window is still there instead of this one, see cover.rs. */

void showPage(QWidget *page)
{
    window->pages->setCurrentWidget(page);
    if (!heldBack)
        window->show();
}

} // namespace

extern "C" {

/* Once more after each game: the window is still there then. */
void rfq_init(const char *bios_folder, const char *game_folder, bool big_picture)
{
    static QByteArray place; /* of the window, while big picture mode takes its place */
    if (window && window->menu && !big_picture) {
        delete window;
        window = new MainWindow;
        window->biosFolder = QFile::decodeName(bios_folder);
        window->restoreGeometry(place);
    }
    if (window) {
        window->lastFolder = QFile::decodeName(game_folder);
        /* The user has asked for it in the menu. */
        if (big_picture && !window->menu) {
            place = window->saveGeometry();
            window->becomeBigPicture();
        }
        return;
    }
    static int argc = 1;
    static char name[] = "rfe", *argv[] = {name, nullptr};
    QCoreApplication::setApplicationName("rfe"); QGuiApplication::setApplicationDisplayName("ReallyFriendlyEmulator");
    new QApplication(argc, argv); /* lives as long as the process */
    /* Netplay goes on while a dialog is open. */
    auto *meanwhile = new QTimer(qApp);
    QObject::connect(meanwhile, &QTimer::timeout, qApp, [] { rfe_meanwhile(); });
    meanwhile->start(30);
    /* Qt adopts the user's locale; cores expect "1.5", not "1,5", from the C library. */
    std::setlocale(LC_NUMERIC, "C");
    QApplication::setQuitOnLastWindowClosed(false);
    window = new MainWindow;
    window->biosFolder = QFile::decodeName(bios_folder);
    window->lastFolder = QFile::decodeName(game_folder);
    if (big_picture)
        window->becomeBigPicture();
}

void rfq_warn(const char *text) { QMessageBox::warning(window, "ReallyFriendlyEmulator", str(text)); }

/* problem: why the last game did not start, or empty */
void rfq_library_show(const char *problem)
{
    window->library->problem->setText(str(problem));
    window->library->problem->setVisible(*problem);
    showPage(window->library);
}

void rfq_library_begin() { window->library->begin(); }

/* path: empty for a category. place: IS_... */
void rfq_library_add(int depth, const char *name, const char *id, const char *path, const char *system, const char *release, const char *publisher, int place, int can)
{
    window->library->add(depth, str(name), str(id), path, {str(system), str(release), str(publisher)}, place, can);
}

void rfq_library_end() { window->library->end(); }

void rfq_set_cache(double gigabytes, double reserve, double small, bool scan)
{
    cacheSize = gigabytes;
    reserveSize = reserve;
    smallSize = small;
    scanAtStart = scan;
}

void rfq_set_cached(const double *sizes, int count) { cachedGames = QList<double>(sizes, sizes + count); }

void rfq_set_place_icon(int place, int side, const uint8_t *pixels) { placeIcons[place] = QImage(pixels, side, side, side * 4, QImage::Format_RGBA8888_Premultiplied).copy(); }


/* What the user types, until the next call; null if they would rather not */
const char *rfq_ask_text(const char *title, const char *note, const char *typed)
{
    static QByteArray text;
    QInputDialog d(window);
    d.setWindowTitle(str(title));
    d.setLabelText(str(note));
    d.setTextValue(str(typed));
    d.resize(460, d.sizeHint().height());
    if (d.exec() != QDialog::Accepted)
        return nullptr;
    text = d.textValue().toUtf8();
    return text.constData();
}

/* status: what goes on. nothing: what to say while there are no games */
void rfq_library_say(const char *status, const char *nothing)
{
    window->library->status->setText(str(status));
    window->library->nothing->setText(str(nothing));
}

/* One on each line */
void rfq_set_folders(const char *folders) { gameFolders = str(folders).split('\n', Qt::SkipEmptyParts); }

/* Start asking. button: its text */
void rfq_ask(const char *title, const char *system, const char *text, const char *problem, int n, const char *const *names,
            const char *const *notes, const char *const *pictures, const char *button)
{
    window->setWindowTitle("ReallyFriendlyEmulator");
    window->title->setText(str(title));
    window->system->setText(str(system));
    window->text->setText(str(text));
    window->problem->setText(str(problem));
    window->problem->setVisible(*problem);
    window->warningIcon->setVisible(*problem);
    window->buttonText = str(button);
    checks = false;
    window->abouts.clear();
    window->allFacts.clear();
    window->boxes.clear();
    window->describe();
    window->list->setDragDropMode(QAbstractItemView::NoDragDrop);
    window->list->clear();
    window->list->setFont(QFont());
    int room = 1;
    for (int i = 0; i < n; i++)
        room = qBound(room, int(str(pictures[i]).count('\n')), 4);
    window->list->setIconSize(glyphsSize(room));
    for (int i = 0; i < n; i++) {
        QString note = str(notes[i]);
        auto *item = new QListWidgetItem(note.isEmpty() ? str(names[i]) : str(names[i]) + "\n" + note, window->list);
        item->setIcon(glyphs(str(pictures[i]), window->list, room));
    }
    window->list->setCurrentRow(0);
    window->nameButton();
    answer = -1;
    turns = false;
    window->setEdits(false);
    window->setPlaces({});
    window->nameButton();
    showPage(window->chooser);
    window->list->setFocus();
}

/* For what rfq_ask shows, until its next call: what is said of each line below the list, and above that in boxes */
void rfq_describe(int n, const char *const *abouts, const char *const *facts, const char *const *boxes)
{
    for (int i = 0; i < n; i++) {
        window->abouts << str(abouts[i]);
        window->allFacts << str(facts[i]);
        window->boxes << str(boxes[i]);
    }
    window->describe();
}

void rfq_select(int line) { window->list->setCurrentRow(line); }
int rfq_selected(void) { return window->list->currentRow(); }

/* For what rfq_ask shows, until its next call */
void rfq_turns(bool on) { turns = on; }

void rfq_screens(const char *name)
{
    if (window)
        window->screens(name);
}
/* on: '1' for each line that is ticked, '-' for those without a box. add: what a button for more is called, if there is one */
void rfq_checks(const char *on, bool movable, const char *add)
{
    QListWidget *list = window->list;
    for (int i = 0; i < list->count() && on[i]; i++) {
        QListWidgetItem *item = list->item(i);
        item->setFlags(Qt::ItemIsSelectable | Qt::ItemIsEnabled | (on[i] == '-' ? Qt::NoItemFlags : Qt::ItemIsUserCheckable) | (movable ? Qt::ItemIsDragEnabled : Qt::NoItemFlags));
        if (on[i] != '-')
            item->setCheckState(on[i] == '1' ? Qt::Checked : Qt::Unchecked);
    }
    if (movable)
        list->setDragDropMode(QAbstractItemView::InternalMove);
    if (*add) {
        window->setEdits(true);
        window->restore->hide();
        window->add->setText(str(add));
        window->clear->setText(T("Remove"));
        window->clear->setVisible(!movable);
    }
    checks = true;
}
/* One on each line */
void rfq_places(const char *folders) { window->setPlaces(str(folders).split('\n', Qt::SkipEmptyParts)); }
void rfq_check(int line, bool on)
{
    QSignalBlocker quiet(window->list);
    if (QListWidgetItem *item = window->list->item(line))
        item->setCheckState(on ? Qt::Checked : Qt::Unchecked);
}
/* tip: shown while the mouse is over the line. grey: it cannot be ticked */
void rfq_about(int line, const char *tip, bool grey)
{
    QSignalBlocker quiet(window->list);
    QListWidgetItem *item = window->list->item(line);
    if (!item)
        return;
    item->setToolTip(str(tip));
    if (grey) {
        if (item->checkState() == Qt::Unchecked)
            item->setFlags(item->flags() & ~Qt::ItemIsUserCheckable);
        item->setForeground(window->palette().brush(QPalette::Disabled, QPalette::Text));
    }
}
void rfq_integrations(bool on) { toIntegrations = on; }
bool rfq_saves(const char *title, const char *problem, int *chosen) { return window->saves(str(title), str(problem), chosen); }
void rfq_open_settings(void) { window->settings(); }
void rfq_set_pause_on_blur(bool on) { pauseOnBlur = on; }
void rfq_item_picture(int line, const char *file)
{
    QPixmap picture(QFile::decodeName(file));
    if (QListWidgetItem *item = window->list->item(line); item && !picture.isNull()) {
        window->list->setIconSize({40, 40});
        item->setIcon(picture);
    }
}
void rfq_mono(bool on)
{
    if (on)
        window->list->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
}
void rfq_rename(const char *line) { window->list->currentItem()->setText(str(line)); }
void rfq_edits(bool on) { window->setEdits(on); }

/* text: what to show in the current line meanwhile; until the next rfq_ask */
void rfq_waiting(const char *text)
{
    window->setWaiting(true);
    window->list->currentItem()->setText(str(text));
}

/* From now on (or no longer) a pressed key does nothing but end up in ZqEvents.captured. */
void rfq_capture_key(bool on)
{
    capturing = on;
    events.captured = 0;
}

/* The game's keys are followed without a game, except for Escape. */
void rfq_watch_keys(bool on)
{
    if (on || watching)
        releaseKeys();
    watching = on;
}

void rfq_set_keys(const int32_t *codes, const int32_t *targets, int n)
{
    keys.clear();
    for (int i = 0; i < n; i++)
        keys.push_back({codes[i], targets[i], false});
    events.keys = 0;
}

/* Valid until the next call */
const char *rfq_key_name(int32_t code)
{
    static QByteArray name;
    name = code == XK_Shift_R ? QByteArray(T("Right Shift")) : QKeySequence(code).toString(QKeySequence::NativeText).toUtf8();
    return name.constData();
}

/* One more, for what those before it lack */
void rfq_glyph_font(const uint8_t *ttf, int size)
{
    static QSet<const uint8_t *> known;
    if (known.contains(ttf))
        return;
    known.insert(ttf);
    int id = QFontDatabase::addApplicationFontFromData(QByteArray(reinterpret_cast<const char *>(ttf), size));
    glyphFonts += QFontDatabase::applicationFontFamilies(id);
}

/* The gamepad setup of the desktop window */
void rfq_pads_show(const char *title, const char *system, bool in_game)
{
    PadsPage *p = window->pads;
    window->setWindowTitle(str(title));
    p->title->setText(str(title));
    p->system->setText(str(system));
    p->start->setText(in_game ? T("Back to the Game") : T("Start Game"));
    p->cancel->setVisible(!in_game);
    padsInput.clear();
    showPage(p);
    p->start->setFocus();
}

void rfq_pads_rows(int n) { window->pads->setRows(n); }

static void fill(QComboBox *box, const char *lines, int chosen, bool first_is_none)
{
    QStringList all = str(lines).split('\n', Qt::SkipEmptyParts);
    if (first_is_none)
        all.prepend(T("Not used"));
    box->clear();
    box->addItems(all);
    box->setCurrentIndex(first_is_none ? chosen + 1 : chosen);
    box->setVisible(!all.isEmpty());
    box->setEnabled(all.size() > 1);
}

/* The lists have a line for each choice. port: -1 if it is not used. The picture is a PNG. */
void rfq_pads_row(int row, const char *name, const char *detail, const uint8_t *png, int size, const char *ports, int port,
                 const char *types, int type, const char *mappings, int mapping, const char *warning)
{
    PadsPage::Row &r = window->pads->rows[row];
    QString text = "<b>" + str(name).toHtmlEscaped() + "</b>";
    if (*detail)
        text += "<br><small>" + str(detail).toHtmlEscaped() + "</small>";
    r.name->setText(text);
    QPixmap full;
    full.loadFromData(png, uint(size), "PNG");
    double d = window->devicePixelRatio();
    full = full.scaled((QSizeF(r.picture->size()) * d).toSize(), Qt::KeepAspectRatio, Qt::SmoothTransformation);
    full.setDevicePixelRatio(d);
    r.picture->setPixmap(full);
    fill(r.port, ports, port, true);
    fill(r.type, types, type, false);
    fill(r.mapping, mappings, mapping, false);
    r.customize->setVisible(port >= 0);
    r.warning->setText(*warning ? "\u26a0 " + str(warning) : QString());
    r.warning->setVisible(*warning);
}

/* A line for each multitap; none if it does not matter */
void rfq_pads_taps(const char *lines, int chosen)
{
    fill(window->pads->tap, lines, chosen, false);
    window->pads->tapName->setVisible(*lines);
}

void rfq_pads_others(const char *lines, const char *waiting, bool done)
{
    PadsPage *p = window->pads;
    p->others->setText(QString::fromUtf8(lines));
    p->others->setVisible(*lines != 0);
    p->waiting->setText(QString::fromUtf8(waiting));
    p->waiting->setVisible(*waiting != 0);
    p->start->setText(done ? T("Not ready") : T("Ready"));
}

/* Where the HTTP gamepad is found: a PNG, an address, both or neither */
void rfq_pads_web(const uint8_t *png, int size, const char *url)
{
    PadsPage *p = window->pads;
    QPixmap code;
    if (size) {
        code.loadFromData(png, uint(size), "PNG");
        double d = window->devicePixelRatio();
        code = code.scaled(QSize(140, 140) * d, Qt::KeepAspectRatio, Qt::SmoothTransformation);
        code.setDevicePixelRatio(d);
    }
    p->code->setPixmap(code);
    p->code->setVisible(size != 0);
    p->url->setText(QString::fromUtf8(url));
    p->url->setVisible(*url != 0);
    p->via->setVisible(size != 0 || *url != 0);
}

void rfq_pads_light(int row) { window->pads->rows[row].back->light(); }

bool rfq_pads_input(int *what, int *row, int *value)
{
    if (padsInput.isEmpty())
        return false;
    PadsInput i = padsInput.dequeue();
    *what = i.what;
    *row = i.row;
    *value = i.value;
    return true;
}

/* Something to read; its title is before the first line break */
void rfq_text(const char *title, const char *text)
{
    QDialog d(window);
    d.setWindowTitle(str(title).replace('\n', " - "));
    auto *view = new QPlainTextEdit(str(text), &d);
    view->setReadOnly(true);
    view->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
    auto *buttons = new QDialogButtonBox(QDialogButtonBox::Close, &d);
    QObject::connect(buttons, &QDialogButtonBox::rejected, &d, &QDialog::reject);
    auto *box = new QVBoxLayout(&d);
    box->addWidget(view);
    box->addWidget(buttons);
    d.resize(760, 560);
    d.exec();
}

void rfq_open_file(const char *path) { QDesktopServices::openUrl(QUrl::fromLocalFile(QFile::decodeName(path))); }
void rfq_open_bios_folder() { QDesktopServices::openUrl(QUrl::fromLocalFile(window->biosFolder)); }

int rfq_answer()
{
    int a = answer;
    answer = -1;
    return a;
}

void rfq_hold_back() { heldBack = true; }

/* A game's window is there instead. */
void rfq_hide()
{
    heldBack = true;
    window->hide();
}

void rfq_reveal()
{
    heldBack = false;
    window->show();
}

/* Something else that can be done during a download; empty: nothing. Until the page is left */
void rfq_offer(const char *what)
{
    window->launchNow->setText(str(what));
    window->launchNow->setVisible(*what);
}

/* part < 0: unknown */
void rfq_progress(const char *text, double part)
{
    window->status->setText(str(text));
    window->bar->setRange(0, part < 0 ? 0 : 1000);
    window->bar->setValue(int(part * 1000));
    if (window->pages->currentWidget() != window->progress)
        showPage(window->progress);
}

/* api: 0 compatible, 1 core profile, 2 ES */
bool rfq_view_open(const char *title, float aspect, int api, int major, int minor, bool debug, bool for_core)
{
    QSurfaceFormat format;
    if (api) {
        format.setRenderableType(api == 2 ? QSurfaceFormat::OpenGLES : QSurfaceFormat::OpenGL);
        format.setProfile(api == 1 ? QSurfaceFormat::CoreProfile : QSurfaceFormat::NoProfile);
        format.setVersion(major, minor);
    }
    if (debug)
        format.setOption(QSurfaceFormat::DebugContext);
    auto *view = new GameView;
    view->setSurfaceType(QSurface::OpenGLSurface);
    view->setFormat(format);
    auto create = [&](QOpenGLContext *share) -> QOpenGLContext * {
        auto *c = new QOpenGLContext;
        c->setFormat(format);
        c->setShareContext(share);
        if (c->create())
            return c;
        delete c;
        return nullptr;
    };
    if (for_core && !(view->coreContext = create(nullptr))) {
        delete view;
        return false;
    }
    if (!(view->context = create(view->coreContext))) {
        delete view;
        return false;
    }
    window->view = view;
    window->container = QWidget::createWindowContainer(view); /* takes the window over */
    window->container->setFocusPolicy(Qt::StrongFocus);
    window->pages->addWidget(window->container);
    window->inGame(true);
    if (!window->menu && !window->isFullScreen() && !window->isMaximized()) {
        QSize screen = window->screen()->availableSize();
        double height = qMin(qMin(screen.height() * 0.8, screen.width() * 0.9 / aspect), 960.0);
        window->resize(int(height * aspect), int(height) + window->menuBar()->sizeHint().height());
    }
    window->setWindowTitle(str(title));
    heldBack = false;
    showPage(window->container);
    window->container->setFocus();
    /* Contexts can be used once the window is there. */
    QElapsedTimer t;
    for (t.start(); !view->isExposed() && t.elapsed() < 2000;)
        QCoreApplication::processEvents(QEventLoop::AllEvents, 10);
    return true;
}

void rfq_view_close()
{
    if (!window->view)
        return;
    menuOver = false;
    window->inGame(false);
    if (QOpenGLContext *c = QOpenGLContext::currentContext())
        c->doneCurrent();
    leaveSecond();
    window->view = nullptr;
    window->pages->removeWidget(window->container);
    delete window->container; /* and the view with it */
    window->container = nullptr;
}

bool rfq_make_current(bool core)
{
    GameView *v = window->view;
    QOpenGLContext *c = core ? v->coreContext : v->context;
    return QOpenGLContext::currentContext() == c || c->makeCurrent(v);
}

void rfq_swap()
{
    /* Without a visible window there is nothing to swap; the pacing notices. */
    if (window->view->isExposed())
        window->view->context->swapBuffers(window->view);
}

/* The largest display besides the one that the game fills; false if there is none, or if the game is in a window, which is not
 * to take a whole display away from what else is there. Its window takes a moment. */
bool rfq_second_size(uint32_t *width, uint32_t *height)
{
    QScreen *own = window->view->screen(), *other = nullptr;
    if (window->isFullScreen())
        for (QScreen *s : QGuiApplication::screens())
            /* One with the same picture is not another. */
            if (s != own && !s->geometry().intersects(own->geometry()) && (!other || isLarger(s, other)))
                other = s;
    if (second && second->screen() != other)
        leaveSecond();
    if (!other)
        return false;
    if (!second)
        second = new SecondView(window->view->format(), other);
    QSizeF s = QSizeF(second->size()) * second->devicePixelRatio();
    *width = qMax(1, qRound(s.width()));
    *height = qMax(1, qRound(s.height()));
    return second->isExposed();
}

bool rfq_second_larger() { return second && isLarger(second->screen(), window->view->screen()); }

int rfq_second_touched()
{
    if (!second)
        return -1;
    bool here = false, there = false;
    for (const QInputDevice *d : QInputDevice::devices())
        if (d->type() == QInputDevice::DeviceType::TouchScreen) {
            QRect r = d->availableVirtualGeometry();
            if (r.isEmpty())
                return -1;
            here |= r.intersects(window->view->screen()->geometry());
            there |= r.intersects(second->screen()->geometry());
        }
    return here == there ? -1 : there;
}

void rfq_swap_interval(int interval);

bool rfq_second_begin()
{
    if (!second || !second->isExposed() || !window->view->context->makeCurrent(second))
        return false;
    /* Its own pace must not hold up the game's window. */
    if (!second->paced)
        rfq_swap_interval(0);
    second->paced = true;
    return true;
}

void rfq_second_end()
{
    window->view->context->swapBuffers(second);
    window->view->context->makeCurrent(window->view);
}

void rfq_second_leave() { leaveSecond(); }

bool rfq_second_mouse(int *x, int *y, bool *down)
{
    if (!second || !second->inside)
        return false;
    *x = qRound(second->at.x());
    *y = qRound(second->at.y());
    *down = second->down;
    return true;
}

void rfq_size(uint32_t *width, uint32_t *height)
{
    QSizeF s = QSizeF(window->view->size()) * window->view->devicePixelRatio();
    *width = qMax(1, qRound(s.width()));
    *height = qMax(1, qRound(s.height()));
}

double rfq_display_hz() { return window->view->screen() ? window->view->screen()->refreshRate() : 0; }

const void *rfq_proc_address(const char *name)
{
    GameView *v = window->view;
    if (!v)
        return nullptr;
    QOpenGLContext *c = v->coreContext ? v->coreContext : v->context;
    return reinterpret_cast<const void *>(c->getProcAddress(name));
}

/* Qt fixes the swap interval when a window is made, but it has to follow the game's frame rate. */
void rfq_swap_interval(int interval)
{
    using GetCurrent = void *(*)();
    auto in = [](const char *lib, const char *name) -> void * {
        void *l = dlopen(lib, RTLD_LAZY | RTLD_NOLOAD);
        return l ? dlsym(l, name) : nullptr;
    };
    auto eglDisplay = reinterpret_cast<GetCurrent>(in("libEGL.so.1", "eglGetCurrentDisplay"));
    if (eglDisplay && eglDisplay()) {
        auto set = reinterpret_cast<unsigned (*)(void *, int)>(in("libEGL.so.1", "eglSwapInterval"));
        if (set)
            set(eglDisplay(), interval);
        return;
    }
    for (const char *lib : {"libGLX.so.0", "libGL.so.1"}) {
        auto display = reinterpret_cast<GetCurrent>(in(lib, "glXGetCurrentDisplay"));
        auto drawable = reinterpret_cast<unsigned long (*)()>(in(lib, "glXGetCurrentDrawable"));
        if (!display || !drawable || !display())
            continue;
        QOpenGLContext *c = window->view->context;
        if (auto set = reinterpret_cast<void (*)(void *, unsigned long, int)>(c->getProcAddress("glXSwapIntervalEXT")))
            set(display(), drawable(), interval);
        return;
    }
}

void rfq_menu_size(uint32_t *width, uint32_t *height)
{
    if (!window->isVisible())
        showPage(window->menu);
    /* Nothing is laid out before it is shown, but the menu will be all there is. */
    /* A page that is not in front may still have an older size. */
    QSizeF s = QSizeF(heldBack ? window->size() : menuOver ? window->pages->size() : window->menu->size()) * window->menu->devicePixelRatio();
    *width = qMax(1, qRound(s.width()));
    *height = qMax(1, qRound(s.height()));
}

/* Brings the menu to the front, with a picture of the size above. */
void rfq_menu_show(const uint8_t *rgba, uint32_t width, uint32_t height)
{
    window->menu->picture = QImage(rgba, int(width), int(height), int(width) * 4, QImage::Format_RGBX8888).copy();
    window->menu->update();
    menuOver = false;
    if (window->pages->currentWidget() != window->menu) {
        menuInput.clear();
        releaseKeys();
        showPage(window->menu);
        window->menu->setFocus();
    }
}

/* From now on the game's window shows the menu, over the game, until rfq_menu_show or rfq_menu_close. */
void rfq_menu_over()
{
    if (window->pages->currentWidget() != window->container) {
        releaseKeys();
        showPage(window->container);
        window->container->setFocus();
    }
    menuOver = true;
}

/* The arrow key that is held: as `what` below, or -1 */
int rfq_menu_held() { return heldArrow; }

/* All of them: 1 for up, 2 for down, 4 for left, 8 for right */
int rfq_menu_arrows() { return arrows; }

bool rfq_menu_alt() { return QGuiApplication::keyboardModifiers() & Qt::AltModifier; }

/* Is there a page to type on, or not any more? True: keys come from a real keyboard. */
bool rfq_menu_types(bool) { return true; }

bool rfq_menu_input(int *what, int *x, int *y)
{
    if (menuInput.isEmpty())
        return false;
    MenuInput i = menuInput.dequeue();
    *what = i.what;
    *x = i.x;
    *y = i.y;
    return true;
}

/* Back from a menu to the game. */
void rfq_menu_close(const char *title)
{
    window->setWindowTitle(str(title));
    menuOver = false;
    releaseKeys();
    showPage(window->container);
    window->container->setFocus();
}

void rfq_poll(ZqEvents *out)
{
    static QByteArray opened, added, removed, game;
    QCoreApplication::processEvents();
    /* Widgets closed by the events */
    QCoreApplication::sendPostedEvents(nullptr, QEvent::DeferredDelete);
    opened = openPath;
    openPath.clear();
    *out = events;
    out->open = opened.isEmpty() ? nullptr : opened.constData();
    added = std::exchange(addFolder, QByteArray());
    removed = std::exchange(removeFolder, QByteArray());
    out->add_folder = added.isEmpty() ? nullptr : added.constData();
    out->remove_folder = removed.isEmpty() ? nullptr : removed.constData();
    out->add_server = std::exchange(addServer, false);
    out->netplay = std::exchange(netplay, false);
    out->cache = std::exchange(newCacheSize, -1);
    out->reserve = reserveSize;
    out->small = smallSize;
    out->scan_at_start = std::exchange(newScanAtStart, -1);
    out->rescan = std::exchange(rescan, false);
    out->game_action = std::exchange(gameAction, DO_NOTHING);
    game = std::exchange(gamePath, QByteArray());
    out->game = game.isEmpty() ? nullptr : game.constData();
    events.moved_x = events.moved_y = 0;
    events.quit = events.retime = events.reset = events.gamepads = events.big_picture = false;
    events.page = NO_PAGE;
    events.captured = 0;
}

} // extern "C"
