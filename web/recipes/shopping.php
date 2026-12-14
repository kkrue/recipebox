<?php
// The shopping list made in Recipe Box, to take to the store. Items are
// checked off on this device only; the list itself is edited in the app.
declare(strict_types=1);
require __DIR__ . '/lib/app.php';

$items = has_tables() ? db()->query('SELECT name, item_key, quantity FROM shopping ORDER BY lower(name)')->fetchAll() : [];

page_top('Shopping list', 'shopping');
echo '<main class="wrap" data-list="shopping">';
echo '<h1>Shopping list</h1>';
if (!$items) {
    echo '<div class="empty"><p>The shopping list is empty. Add to it in Recipe Box by right-clicking any ingredient.</p></div>';
} else {
    $n = count($items);
    echo '<p class="muted small">' . $n . ' item' . ($n === 1 ? '' : 's') . '. Tap an item to check it off. <button type="button" class="linkish uncheck">Uncheck all</button></p>';
    echo '<ul class="checklist">';
    foreach ($items as $it) {
        echo '<li tabindex="0" data-key="' . h($it['item_key'] . '|' . $it['quantity']) . '"><span class="box" aria-hidden="true"></span><span class="what"><b>' . h($it['name']) . '</b>'
            . ($it['quantity'] !== '' ? ' <span class="qty">' . h($it['quantity']) . '</span>' : '') . '</span></li>';
    }
    echo '</ul>';
}
echo '</main>';
page_bottom();
