<?php
// One recipe, laid out for cooking from: big text, ingredients beside the
// steps on wide screens, tap to check things off, step photos under their steps.
declare(strict_types=1);
require __DIR__ . '/lib/app.php';

$id = (int) ($_GET['id'] ?? 0);
$st = db()->prepare("SELECT * FROM recipes WHERE id = ? AND status = 'ready'");
$st->execute([$id]);
$r = $st->fetch();
if (!$r) {
    fail(404, 'Recipe not found', 'It may have been deleted.');
}
$ph = db()->prepare('SELECT id, is_cover, step FROM photos WHERE recipe_id = ? ORDER BY is_cover DESC, id');
$ph->execute([$id]);
$photos = $ph->fetchAll();
$ordinary = array_values(array_filter($photos, fn($p) => (int) $p['step'] === 0));
$byStep = [];
foreach ($photos as $p) {
    if ((int) $p['step'] > 0) {
        $byStep[(int) $p['step']][] = (int) $p['id'];
    }
}

// Units: the recipe's own choice unless the link asks for another.
$units = units_param(in_array($r['units'] ?? '', ['metric', 'us'], true) ? $r['units'] : 'written');
$conv = fn(string $s) => $units === 'written' ? $s : convert_text($s, $units);
$ingredients = $units === 'written' ? $r['ingredients'] : convert_ingredients($r['ingredients'], $units);

page_top($r['title']);
echo '<main class="wrap recipe" data-recipe="' . $id . '">';
echo '<div class="bar"><a class="back" href="./">← All recipes</a>' . units_switch('recipe.php', ['id' => $id], $units)
    . '<button type="button" class="awake" hidden aria-pressed="false">Keep screen on</button></div>';

echo '<article><header class="head"><h1' . (($r['stub'] ?? 0) ? ' class="stub"' : '') . '>' . h($r['title']) . '</h1>';
if ($r['description'] !== '') {
    echo '<p class="desc">' . h($r['description']) . '</p>';
}
echo '</header>';

if ($ordinary) {
    $cover = array_shift($ordinary);
    echo '<figure class="cover"><a href="photo.php?id=' . (int) $cover['id'] . '" class="zoom"><img src="photo.php?id=' . (int) $cover['id'] . '" alt="' . h($r['title']) . '"></a></figure>';
    if ($ordinary) {
        echo '<div class="thumbs">';
        foreach ($ordinary as $p) {
            echo '<a href="photo.php?id=' . (int) $p['id'] . '" class="zoom"><img src="photo.php?id=' . (int) $p['id'] . '" alt="" loading="lazy"></a>';
        }
        echo '</div>';
    }
}

$facts = facts_of($r['facts']);
if ($facts) {
    echo '<dl class="facts">';
    foreach ($facts as $f) {
        echo '<div><dt>' . h($f['label'] ?? '') . '</dt><dd>' . h($conv($f['value'] ?? '')) . '</dd></div>';
    }
    echo '</dl>';
}

echo '<div class="cook">';
echo '<section class="ingredients"><h2>Ingredients</h2>';
foreach (ingredient_groups($ingredients) as [$head, $lines]) {
    if ($head !== null) {
        echo '<h3>' . h($head) . '</h3>';
    }
    echo '<ul>';
    foreach ($lines as $l) {
        echo '<li tabindex="0">' . rich($l) . '</li>';
    }
    echo '</ul>';
}
echo '</section>';

$steps = steps_of($r['instructions']);
echo '<section class="steps"><h2>Instructions</h2>';
if (!$steps) {
    echo '<p class="muted">No instructions in the original.</p>';
}
$open = false;
foreach ($steps as $s) {
    if ($s[0] === 'h') {
        echo ($open ? '</ol>' : '') . '<h3>' . h($s[1]) . '</h3>';
        $open = false;
        continue;
    }
    if (!$open) {
        echo '<ol start="' . $s[1] . '">';
        $open = true;
    }
    echo '<li value="' . $s[1] . '"><p tabindex="0">' . rich($conv($s[2])) . '</p>';
    foreach ($byStep[$s[1]] ?? [] as $pid) {
        echo '<a href="photo.php?id=' . $pid . '" class="zoom stepphoto"><img src="photo.php?id=' . $pid . '" alt="Step ' . $s[1] . '" loading="lazy"></a>';
    }
    echo '</li>';
}
echo ($open ? '</ol>' : '') . '</section></div>';

if (trim($r['notes']) !== '') {
    echo '<section class="notes"><h2>Notes</h2>';
    foreach (preg_split('/\n\s*\n|\n(?=[-*•])/u', trim($r['notes'])) as $para) {
        echo '<p>' . nl2br(rich($conv(ltrim($para, "-*• ")))) . '</p>';
    }
    echo '</section>';
}

$meta = array_filter([$r['category'], $r['cuisine']]);
// The Source as set in the app ("Mom's card box", a web address...), linked when
// it's an address. The default "User-entered" says nothing, so it's left out.
$source = trim($r['source']);
$src = match (true) {
    $source === '' || $source === 'User-entered' => '',
    (bool) preg_match('#^https?://\S+$#', $source) => '<a href="' . h($source) . '" rel="noopener noreferrer" target="_blank">'
        . h(preg_replace('/^www\./', '', (string) parse_url($source, PHP_URL_HOST)) ?: $source) . '</a>',
    default => h($source),
};
echo '<footer class="meta">' . h(implode(' · ', $meta)) . ($meta && $src !== '' ? ' · ' : '') . ($src !== '' ? 'Source: ' . $src : '') . '</footer>';
echo '</article></main>';
echo '<dialog class="lightbox"><img alt=""><button type="button" aria-label="Close">×</button></dialog>';
page_bottom();
