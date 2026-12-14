<?php
// All recipes: search, category and cuisine filters, cards with photos.
declare(strict_types=1);
require __DIR__ . '/lib/app.php';

$q = trim((string) ($_GET['q'] ?? ''));
$cat = (string) ($_GET['cat'] ?? '');
$cui = (string) ($_GET['cui'] ?? '');

page_top('Recipe Box', 'recipes');
echo '<main class="wrap">';

if (!has_tables()) {
    echo '<div class="empty"><h1>No recipes yet</h1><p>Recipes appear here once Recipe Box on the Mac is using this database.</p></div></main>';
    page_bottom();
    exit;
}

$where = ["r.status = 'ready'"];
$args = [];
if ($q !== '') {
    // Every word must appear somewhere (title, ingredients, steps, notes, tags...).
    foreach (preg_split('/\s+/u', $q, -1, PREG_SPLIT_NO_EMPTY) as $i => $w) {
        $where[] = "(r.title || ' ' || r.description || ' ' || r.category || ' ' || r.cuisine || ' ' || r.tags || ' ' || r.ingredients || ' ' || r.instructions || ' ' || r.notes) ILIKE :w$i";
        $args["w$i"] = '%' . addcslashes($w, '%_\\') . '%';
    }
}
if ($cat !== '') {
    $where[] = 'r.category = :cat';
    $args['cat'] = $cat;
}
if ($cui !== '') {
    $where[] = 'r.cuisine = :cui';
    $args['cui'] = $cui;
}
$sql = "SELECT r.id, r.title, r.description, r.category, r.cuisine, r.ingredients,
        (SELECT p.id FROM photos p WHERE p.recipe_id = r.id ORDER BY p.is_cover DESC, p.step DESC, p.id LIMIT 1) AS photo
        FROM recipes r WHERE " . implode(' AND ', $where) . ' ORDER BY lower(r.title)';
$st = db()->prepare($sql);
$st->execute($args);
$recipes = $st->fetchAll();

// Filter chips: only categories and cuisines that have recipes.
$facet = fn(string $col) => db()->query("SELECT $col AS v, count(*) AS n FROM recipes WHERE status = 'ready' AND $col <> '' GROUP BY $col ORDER BY lower($col)")->fetchAll();
$cats = $facet('category');
$cuis = $facet('cuisine');

echo '<form class="search" action="./" method="get" role="search">'
    . '<input type="search" name="q" value="' . h($q) . '" placeholder="Search recipes" aria-label="Search" autocomplete="off">'
    . ($cat !== '' ? '<input type="hidden" name="cat" value="' . h($cat) . '">' : '')
    . ($cui !== '' ? '<input type="hidden" name="cui" value="' . h($cui) . '">' : '')
    . '<button type="submit">Search</button></form>';

$chips = function (string $label, string $param, array $rows, string $current) use ($q, $cat, $cui): void {
    if (!$rows) {
        return;
    }
    echo '<div class="chips"><span class="label">' . $label . '</span>';
    $base = ['q' => $q, 'cat' => $cat, 'cui' => $cui];
    echo '<a class="chip' . ($current === '' ? ' on' : '') . '" href="' . h(url('./', [$param => ''] + $base)) . '">All</a>';
    foreach ($rows as $r) {
        $on = $r['v'] === $current;
        echo '<a class="chip' . ($on ? ' on' : '') . '" href="' . h(url('./', [$param => $on ? '' : $r['v']] + $base)) . '">' . h($r['v']) . ' <small>' . (int) $r['n'] . '</small></a>';
    }
    echo '</div>';
};
$chips('Category', 'cat', $cats, $cat);
$chips('Cuisine', 'cui', $cuis, $cui);

$n = count($recipes);
echo '<p class="count">' . $n . ' recipe' . ($n === 1 ? '' : 's') . ($q !== '' ? ' matching “' . h($q) . '”' : '') . '</p>';

if (!$recipes && $q === '' && $cat === '' && $cui === '') {
    echo '<div class="empty"><p>No recipes yet. They appear here once Recipe Box on the Mac is using this database.</p></div>';
} elseif (!$recipes) {
    echo '<div class="empty"><p>Nothing found.</p><p><a href="./">Show all recipes</a></p></div>';
} else {
    echo '<ul class="cards">';
    foreach ($recipes as $r) {
        $img = $r['photo'] ? '<img src="photo.php?id=' . (int) $r['photo'] . '" alt="" loading="lazy">' : '<div class="noimg" aria-hidden="true">' . h(mb_first($r['title'])) . '</div>';
        $sub = implode(' · ', array_filter([$r['category'], $r['cuisine']]));
        echo '<li><a href="recipe.php?id=' . (int) $r['id'] . '">' . $img
            . '<div class="text"><h2>' . h($r['title']) . '</h2>'
            . ($sub !== '' ? '<p class="sub">' . h($sub) . '</p>' : '')
            . '<p class="ingr">' . h(ingredient_names($r['ingredients'])) . '</p></div></a></li>';
    }
    echo '</ul>';
}
echo '</main>';
page_bottom();

/** First letter of a title, for cards without a photo. */
function mb_first(string $s): string
{
    return preg_match('/\p{L}/u', $s, $m) ? $m[0] : '·';
}
