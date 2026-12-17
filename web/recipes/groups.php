<?php
// Groups: the list of groups, or one group: its recipes, or their combined ingredient list (view=ingredients).
declare(strict_types=1);
require __DIR__ . '/lib/app.php';

if (!has_tables()) {
    fail(200, 'No groups yet', 'Groups made in Recipe Box on the Mac appear here.');
}
$id = (int) ($_GET['id'] ?? 0);

if ($id === 0) {
    $groups = db()->query("SELECT g.id, g.name, (SELECT count(*) FROM plan_recipes pr JOIN recipes r ON r.id = pr.recipe_id AND r.status = 'ready' WHERE pr.plan_id = g.id) AS n
                           FROM plans g ORDER BY lower(g.name)")->fetchAll();
    page_top('Groups', 'groups');
    echo '<main class="wrap"><h1>Groups</h1>';
    if (!$groups) {
        echo '<div class="empty"><p>No groups yet. Groups made in Recipe Box on the Mac appear here.</p></div>';
    } else {
        echo '<ul class="list">';
        foreach ($groups as $g) {
            $n = (int) $g['n'];
            echo '<li><a href="groups.php?id=' . (int) $g['id'] . '"><span>' . h($g['name']) . '</span><small>' . $n . ' recipe' . ($n === 1 ? '' : 's') . '</small></a></li>';
        }
        echo '</ul>';
    }
    echo '</main>';
    page_bottom();
    exit;
}

$st = db()->prepare('SELECT id, name, units FROM plans WHERE id = ?');
$st->execute([$id]);
$g = $st->fetch();
if (!$g) {
    fail(404, 'Group not found');
}
$st = db()->prepare("SELECT r.id, r.title, r.category, r.cuisine, r.ingredients, " . stub_sql() . " AS stub,
                     (SELECT p.id FROM photos p WHERE p.recipe_id = r.id ORDER BY p.is_cover DESC, p.step DESC, p.id LIMIT 1) AS photo
                     FROM plan_recipes pr JOIN recipes r ON r.id = pr.recipe_id AND r.status = 'ready'
                     WHERE pr.plan_id = ? ORDER BY pr.id");
$st->execute([$id]);
$recipes = $st->fetchAll();

$view = ($_GET['view'] ?? '') === 'ingredients' ? 'ingredients' : 'recipes';
$switch = '<nav class="units views" aria-label="View">';
foreach (['recipes' => 'Recipes', 'ingredients' => 'Ingredients'] as $k => $label) {
    $switch .= '<a' . ($k === $view ? ' class="on" aria-current="true"' : '') . ' href="' . h(url('groups.php', ['id' => $id, 'view' => $k === 'recipes' ? '' : $k])) . '">' . $label . '</a>';
}
$switch .= '</nav>';

page_top($g['name'], 'groups');
echo '<main class="wrap group" data-list="group-' . $id . '">';

if ($view === 'recipes') {
    echo '<div class="bar"><a class="back" href="groups.php">← Groups</a></div><h1>' . h($g['name']) . '</h1>' . $switch;
    echo $recipes ? recipe_cards($recipes) : '<div class="empty"><p>No recipes in this group yet.</p></div>';
} else {
    // Totals need one system: the group's own choice, else what most of its recipes use.
    $default = in_array($g['units'], ['metric', 'us'], true) ? $g['units'] : written_in(implode("\n", array_column($recipes, 'ingredients')));
    $units = units_param($default);
    if ($units === 'written') {
        $units = $default;
    }
    $rows = shopping_list(array_map(fn($r) => [$r['title'], $r['ingredients']], $recipes), $units);
    echo '<div class="bar"><a class="back" href="groups.php">← Groups</a>' . units_switch('groups.php', ['id' => $id, 'view' => $view], $units, false) . '</div>';
    echo '<h1>' . h($g['name']) . '</h1>' . $switch;
    if (!$rows) {
        echo '<div class="empty"><p>No ingredients yet.</p></div>';
    } else {
        echo '<p class="muted small">Tap an item to check it off.</p><ul class="checklist">';
        foreach ($rows as $row) {
            echo '<li tabindex="0" data-key="' . h($row['key']) . '"><span class="box" aria-hidden="true"></span><span class="what"><b>' . h($row['name']) . '</b>'
                . ($row['total'] !== '' ? ' <span class="qty">' . h($row['total']) . '</span>' : '')
                . '<small>' . h($row['recipes']) . '</small></span></li>';
        }
        echo '</ul>';
    }
}
echo '</main>';
page_bottom();
