<?php
// Same cases as the Rust tests in src/units.rs. Run: php tests/units_test.php
declare(strict_types=1);
require __DIR__ . '/../lib/units.php';

$fails = 0;
$count = 0;
function eq($got, $want, string $what): void
{
    global $fails, $count;
    $count++;
    if ($got !== $want) {
        $fails++;
        echo "FAIL $what\n  got:  " . var_export($got, true) . "\n  want: " . var_export($want, true) . "\n";
    }
}
$p = fn(string $s) => parse_ingredient($s);

// reads_quantities
eq($p('- 2 1/4 cups all-purpose flour, sifted')['qty'], 2.25, 'qty 2 1/4');
eq($p('1½ tsp salt')['qty'], 1.5, 'qty 1½');
eq($p('1-1/2 cups milk')['qty'], 1.5, 'qty 1-1/2');
eq($p('1—3/4 cup shortening')['qty'], 1.75, 'qty 1—3/4');
eq($p('½ Tablesp. packed light brown sugar')['qty'], 0.5, 'qty ½');
eq($p('2.5 tbs sugar')['qty'], 2.5, 'qty 2.5');
$r = $p('2-3 cloves garlic');
eq([$r['qty'], $r['qty_hi']], [2.0, 3.0], 'range');
eq($p('a pinch of salt')['qty'], 1.0, 'a pinch');
eq($p('salt to taste')['qty'], null, 'no qty');

// reads_units_and_names
$i = $p('- 2 1/4 cups all-purpose flour, sifted');
eq([$i['unit']['singular'], $i['name']], ['cup', 'all-purpose flour'], 'flour');
$i = $p("2 (15-oz.) cans Hunt's Tomato Sauce, Italian");
eq([$i['unit']['singular'], $i['name']], ['can', "hunt's tomato sauce"], 'cans');
eq($p('1 T butter')['unit']['singular'], 'tbsp', 'T');
eq($p('1 t baking soda')['unit']['singular'], 'tsp', 't');
eq($p('2 large eggs')['unit'], null, 'eggs unit');
eq($p('2 large eggs')['name'], 'eggs', 'eggs name');
eq($p('2 large eggs')['key'], 'egg', 'eggs key');
eq($p('1 egg')['key'], 'egg', 'egg key');
eq($p('1 lb. mild bulk pork sausage')['unit']['singular'], 'lb', 'lb.');
eq($p('12 manicotti noodles, cooked, rinsed and drained')['name'], 'manicotti noodles', 'noodles');
eq($p('freshly ground black pepper')['name'], 'black pepper', 'pepper');
eq($p('1 1/2 c spicy sausage')['unit']['singular'], 'cup', 'c');
eq($p('250 g flour')['unit']['singular'], 'g', 'g');
eq($p('1 garlic bulb')['unit'], null, 'garlic');
$f = $p('1 c. à table (15 ml) de beurre salé');
eq([$f['unit']['singular'], $f['name']], ['tbsp', 'beurre salé'], 'french tbsp');
$f = $p('Une pincée de sel');
eq([$f['qty'], $f['unit']['singular'], $f['name']], [1.0, 'pinch', 'sel'], 'une pincée');
eq($p('3 œufs')['name'], 'œufs', 'œufs');
eq($p('2 tasses de lait')['unit']['singular'], 'cup', 'tasses');
eq($p('12 oz. can evaporated milk')['name'], 'evaporated milk', 'evaporated');
eq($p('2 tb chicken base')['unit']['singular'], 'tbsp', 'tb');
$i = $p("7 (6-oz. can Hunt's Tomato Paste");
eq([$i['unit']['singular'], $i['name']], ['can', "hunt's tomato paste"], 'broken paren');

// liquids
eq($p('2/3 cup milk')['liquid'], true, 'milk liquid');
eq($p('1 tsp vanilla extract')['liquid'], true, 'vanilla liquid');
eq($p('1 cup flour')['liquid'], false, 'flour');
eq($p('8 oz cream cheese')['liquid'], false, 'cream cheese');
eq($p('1 cup milk chocolate chips')['liquid'], false, 'chips');
eq($p('1 teaspoon Baking soda')['liquid'], false, 'soda');

// converts_lines
eq(convert_line('- 2/3 cup milk', METRIC), '- 160 ml milk', 'line milk');
eq(convert_line('- 2 cups flour', METRIC), '- 2 cups flour', 'line flour');
eq(convert_line('- 1 lb. mild bulk pork sausage', METRIC), '- 455 g mild bulk pork sausage', 'line lb');
eq(convert_line('- 8 oz cream cheese', METRIC), '- 225 g cream cheese', 'line oz');
eq(convert_line('- 250 g butter', US), '- 8 ¾ oz butter', 'line g');
eq(convert_line('- 500 ml milk', US), '- 2 ⅛ cups milk', 'line ml');
eq(convert_line('- 1 tsp vanilla', METRIC), '- 5 ml vanilla', 'line tsp');
eq(convert_line('- 2 large eggs', METRIC), '- 2 large eggs', 'line eggs');
eq(convert_line('- 1 qt water', METRIC), '- 945 ml water', 'line qt');
eq(convert_line('- 1 c. à table (15 ml) de beurre salé', US), '- 1 c. à table (1 tbsp) de beurre salé', 'line french');

// converts_text
eq(convert_text('Bake at 350°F for 40 minutes.', METRIC), 'Bake at 175°C for 40 minutes.', 'F');
eq(convert_text('Bake in 425° oven', METRIC), 'Bake in 220°C oven', 'bare deg');
eq(convert_text('Preheat to 180°C.', US), 'Preheat to 350°F.', 'C');
eq(convert_text('In 13x9x2-inch baking dish', METRIC), 'In 33×23×5 cm baking dish', 'pan');
eq(convert_text('a 9-inch pie plate', METRIC), 'a 23 cm pie plate', 'inch');
eq(convert_text('about 2½ inches apart', METRIC), 'about 6 cm apart', 'frac inch');
eq(convert_text('350°F', METRIC), '175°C', 'just F');
eq(convert_text('1 c. à table (15 ml) de beurre salé', US), '1 c. à table (1 tbsp) de beurre salé', 'text ml');
eq(convert_text('2 (15-oz.) cans tomato sauce', METRIC), '2 (425 g) cans tomato sauce', 'text oz');
eq(convert_text('add 250 g of sugar', US), 'add 8 ¾ oz of sugar', 'text g');

// shopping_totals
$rows = shopping_list([['Egg Bread', "- 2/3 cup milk\n- 2 large eggs\n- 3 cups bread flour"], ['Pancakes', "- 1 cup milk\n- 1 egg\n- 1 1/2 cups bread flour"]], US);
$find = fn(array $rows, string $n) => array_values(array_filter($rows, fn($r) => $r['name'] === $n))[0];
eq($find($rows, 'milk')['recipes'], 'Egg Bread (⅔ cup), Pancakes (1 cup)', 'milk uses');
eq($find($rows, 'milk')['total'], '1 ⅔ cups', 'milk total');
eq($find($rows, 'eggs')['total'], '3', 'eggs total');
eq($find($rows, 'bread flour')['total'], '4 ½ cups', 'flour total');
$mix = shopping_list([['A', "- 1 cup sugar\n- 1 tbsp cinnamon"], ['B', "- 1 tablespoon sugar\n- 1 tsp cinnamon"]], US);
eq($find($mix, 'sugar')['total'], '1 cup + 1 tbsp', 'sugar total');
eq($find($mix, 'cinnamon')['total'], '1 ⅓ tbsp', 'cinnamon total');
$m = shopping_list([['A', "- 1 cup milk\n- 2 cups flour"], ['B', '- 250 ml milk']], METRIC);
eq($find($m, 'milk')['total'], '485 ml', 'metric milk');
eq($find($m, 'flour')['total'], '2 cups', 'metric flour');

// names_for_list_view
eq(ingredient_names("- 2 cups flour\n- 2 large eggs\n- 1 egg yolk\n- 1 egg\n### Topping\n- 1 tsp cinnamon"), 'flour, eggs, egg yolk, cinnamon', 'names');

echo $fails === 0 ? "all $count checks passed\n" : "$fails of $count checks failed\n";
exit($fails === 0 ? 0 : 1);
