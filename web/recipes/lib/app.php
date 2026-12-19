<?php
// Recipe Box web viewer: shared pieces (database, helpers, page layout).
// Read-only: it connects with the "recipeweb" account, which can't change anything.
declare(strict_types=1);

require __DIR__ . '/units.php';

/** The newest database structure this viewer understands (see src/startup.rs in Recipe Box). */
const VIEWER_VERSION = 8;

/** The login comes from /etc/recipebox/web.ini (outside the web folder). */
function db(): PDO
{
    static $pdo = null;
    if ($pdo !== null) {
        return $pdo;
    }
    $ini = getenv('RECIPEBOX_WEB_INI') ?: '/etc/recipebox/web.ini';
    $c = @parse_ini_file($ini);
    if ($c === false) {
        fail(500, 'The recipe database settings are missing', "Couldn't read $ini.");
    }
    $dsn = sprintf('pgsql:host=%s;port=%d;dbname=%s', $c['host'] ?? '127.0.0.1', (int) ($c['port'] ?? 5432), $c['dbname'] ?? 'recipes');
    try {
        $pdo = new PDO($dsn, $c['user'] ?? 'recipeweb', $c['password'] ?? '', [
            PDO::ATTR_ERRMODE => PDO::ERRMODE_EXCEPTION,
            PDO::ATTR_DEFAULT_FETCH_MODE => PDO::FETCH_ASSOC,
        ]);
    } catch (PDOException $e) {
        fail(503, "Can't reach the recipe database", 'Is PostgreSQL running on the server?');
    }
    // Recipe Box says here which version a program must understand to use its database.
    try {
        $needs = (int) $pdo->query("SELECT v FROM settings WHERE k = 'schema_needs'")->fetchColumn();
    } catch (PDOException $e) {
        $needs = 0; // an empty database, or one from before this was kept
    }
    if ($needs > VIEWER_VERSION) {
        fail(503, 'This viewer needs an update', 'Recipe Box has upgraded its database. Copy the new version of the web/recipes folder to this server.');
    }
    return $pdo;
}

/** Whether the app has created its tables yet. */
function has_tables(): bool
{
    return (bool) db()->query("SELECT to_regclass('public.recipes') IS NOT NULL")->fetchColumn();
}

function h(?string $s): string
{
    return htmlspecialchars($s ?? '', ENT_QUOTES | ENT_SUBSTITUTE, 'UTF-8');
}

/** SQL for "is a stub", for a recipes table called r. Databases that no newer app has opened yet have no such column. */
function stub_sql(): string
{
    static $sql = null;
    return $sql ??= db()->query("SELECT 1 FROM information_schema.columns WHERE table_schema = 'public' AND table_name = 'recipes' AND column_name = 'stub'")->fetchColumn() ? 'r.stub' : '0';
}

/** A list of recipe cards. Stubs (incomplete on purpose) have their titles in italics. */
function recipe_cards(array $recipes): string
{
    $out = '<ul class="cards">';
    foreach ($recipes as $r) {
        $img = $r['photo'] ? '<img src="photo.php?id=' . (int) $r['photo'] . '" alt="" loading="lazy">' : '<div class="noimg" aria-hidden="true">' . h(mb_first($r['title'])) . '</div>';
        $sub = implode(' · ', array_filter([$r['category'], $r['cuisine']]));
        $out .= '<li><a href="recipe.php?id=' . (int) $r['id'] . '">' . $img
            . '<div class="text"><h2' . ($r['stub'] ? ' class="stub"' : '') . '>' . h($r['title']) . '</h2>'
            . ($sub !== '' ? '<p class="sub">' . h($sub) . '</p>' : '')
            . '<p class="ingr">' . h(ingredient_names($r['ingredients'])) . '</p></div></a></li>';
    }
    return $out . '</ul>';
}

/** First letter of a title, for cards without a photo. */
function mb_first(string $s): string
{
    return preg_match('/\p{L}/u', $s, $m) ? $m[0] : '·';
}

/** Escaped text with **bold** turned into <strong>. */
function rich(string $s): string
{
    return preg_replace('/\*\*(.+?)\*\*/u', '<strong>$1</strong>', h($s));
}

/** A link to this site with query parameters, dropping empty ones. */
function url(string $page, array $q = []): string
{
    $q = array_filter($q, fn($v) => $v !== null && $v !== '');
    return $page . ($q ? '?' . http_build_query($q) : '');
}

/** "metric", "us", or "written", from the query string or a default. */
function units_param(string $default): string
{
    $u = $_GET['u'] ?? $default;
    return in_array($u, ['metric', 'us', 'written'], true) ? $u : 'written';
}

/** Metric / US / As written switch as plain links (no JavaScript needed). */
function units_switch(string $page, array $q, string $current, bool $allow_written = true): string
{
    $opts = $allow_written ? ['written' => 'As written', 'metric' => 'Metric', 'us' => 'US'] : ['metric' => 'Metric', 'us' => 'US'];
    $out = '<nav class="units" aria-label="Units">';
    foreach ($opts as $k => $label) {
        $cls = $k === $current ? ' class="on" aria-current="true"' : '';
        $out .= '<a' . $cls . ' href="' . h(url($page, $q + ['u' => $k])) . '">' . $label . '</a>';
    }
    return $out . '</nav>';
}

function fail(int $code, string $title, string $detail = ''): never
{
    http_response_code($code);
    page_top($title);
    echo '<main class="wrap"><div class="empty"><h1>' . h($title) . '</h1><p>' . h($detail) . '</p><p><a href="./">All recipes</a></p></div></main>';
    page_bottom();
    exit;
}

function page_top(string $title, string $active = ''): void
{
    $nav = [['./', 'Recipes', 'recipes'], ['groups.php', 'Groups', 'groups'], ['shopping.php', 'Shopping list', 'shopping']];
    header('Content-Type: text/html; charset=utf-8');
    echo '<!doctype html><html lang="en"><head><meta charset="utf-8">'
        . '<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">'
        . '<meta name="theme-color" content="#fbf8f3">'
        . '<link rel="icon" href="assets/icon.png"><link rel="apple-touch-icon" href="assets/icon.png">'
        . '<meta name="apple-mobile-web-app-capable" content="yes"><meta name="apple-mobile-web-app-title" content="Recipes">'
        . '<title>' . h($title) . ($title === 'Recipe Box' ? '' : ' · Recipe Box') . '</title>'
        . '<link rel="stylesheet" href="assets/style.css?v=2"></head><body>'
        . '<header class="top"><a class="brand" href="./"><img src="assets/icon.png" alt=""><span><b>Recipe</b> Box</span></a><nav>';
    foreach ($nav as [$href, $label, $key]) {
        echo '<a href="' . $href . '"' . ($key === $active ? ' class="on"' : '') . '>' . $label . '</a>';
    }
    echo '</nav></header>';
}

function page_bottom(): void
{
    echo '<script src="assets/app.js?v=1"></script></body></html>';
}

/** The facts JSON ([{label, value}]) as an array of pairs. */
function facts_of(string $json): array
{
    $v = json_decode($json, true);
    return is_array($v) ? array_values(array_filter($v, fn($f) => is_array($f) && ($f['value'] ?? '') !== '')) : [];
}

/** Ingredients text -> groups: [[heading|null, [lines]], ...] */
function ingredient_groups(string $text): array
{
    $groups = [[null, []]];
    foreach (explode("\n", $text) as $line) {
        $t = trim($line);
        if ($t === '') {
            continue;
        }
        if (str_starts_with($t, '#')) {
            $groups[] = [trim($t, "# \t"), []];
            continue;
        }
        $groups[count($groups) - 1][1][] = ltrim(preg_replace('/^[-*•·]+/u', '', $t));
    }
    return array_values(array_filter($groups, fn($g) => $g[1] || $g[0] !== null));
}

/** Instructions text -> items: ['h', heading] or ['step', n, text]. Numbered like the app. */
function steps_of(string $text): array
{
    $out = [];
    $n = 0;
    foreach (explode("\n", $text) as $line) {
        $t = trim($line);
        if ($t === '') {
            continue;
        }
        if (str_starts_with($t, '#')) {
            $out[] = ['h', trim($t, "# \t")];
            continue;
        }
        $n++;
        $out[] = ['step', $n, preg_replace('/^\d+[.)]\s*/', '', $t)];
    }
    return $out;
}
