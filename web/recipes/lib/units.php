<?php
// Reading ingredient lines and converting measurements.
//
// A PHP port of src/units.rs in Recipe Box, kept function for function so the
// web viewer shows exactly what the Mac app shows. If you change one, change
// the other; tests/units_test.php checks the same cases as the Rust tests.
//
// Strings are handled as UTF-8 bytes, like the Rust code: positions are byte
// offsets. No mbstring needed (the Pi's PHP doesn't have it).

declare(strict_types=1);

const METRIC = 'metric';
const US = 'us';

const K_VOLUME = 'volume'; // factor = millilitres per unit
const K_WEIGHT = 'weight'; // factor = grams per unit
const K_OTHER = 'other';   // cans, cloves, pinches...

/** [aliases, case_sensitive, singular, plural, kind, factor, metric] */
function units_table(): array
{
    static $t = null;
    if ($t !== null) {
        return $t;
    }
    $u = fn(array $a, bool $cs, string $s, string $p, string $k, float $f, bool $m) => ['aliases' => $a, 'cs' => $cs, 'singular' => $s, 'plural' => $p, 'kind' => $k, 'factor' => $f, 'metric' => $m];
    $t = [
        $u(['teaspoons', 'teaspoon', 'teasp.', 'teasp', 'tsps.', 'tsps', 'tsp.', 'tsp',
            'c. à thé', 'c. à café', 'c. à c.', 'c.à.c.', 'cuillères à thé', 'cuillère à thé', 'cuillères à café', 'cuillère à café'], false, 'tsp', 'tsp', K_VOLUME, 4.92892, false),
        $u(['t.', 't'], true, 'tsp', 'tsp', K_VOLUME, 4.92892, false),
        $u(['tablespoons', 'tablespoon', 'tablesp.', 'tablesp', 'tbsps.', 'tbsps', 'tbsp.', 'tbsp', 'tbs.', 'tbs', 'tbl.', 'tbl', 'tb.', 'tb',
            'c. à table', 'c. à soupe', 'c. à s.', 'c.à.s.', 'cuillères à soupe', 'cuillère à soupe', 'cuillères à table', 'cuillère à table'], false, 'tbsp', 'tbsp', K_VOLUME, 14.7868, false),
        $u(['T.', 'T'], true, 'tbsp', 'tbsp', K_VOLUME, 14.7868, false),
        $u(['fluid ounces', 'fluid ounce', 'fl. oz.', 'fl. oz', 'fl oz.', 'fl oz', 'fl.oz.'], false, 'fl oz', 'fl oz', K_VOLUME, 29.5735, false),
        $u(['cups', 'cup', 'c.', 'tasses', 'tasse'], false, 'cup', 'cups', K_VOLUME, 236.588, false),
        $u(['c', 'C'], true, 'cup', 'cups', K_VOLUME, 236.588, false),
        $u(['pints', 'pint', 'pts.', 'pts', 'pt.', 'pt'], false, 'pint', 'pints', K_VOLUME, 473.176, false),
        $u(['quarts', 'quart', 'qts.', 'qts', 'qt.', 'qt'], false, 'quart', 'quarts', K_VOLUME, 946.353, false),
        $u(['gallons', 'gallon', 'gal.', 'gal'], false, 'gallon', 'gallons', K_VOLUME, 3785.41, false),
        $u(['millilitres', 'milliliters', 'millilitre', 'milliliter', 'ml.', 'ml'], false, 'ml', 'ml', K_VOLUME, 1.0, true),
        $u(['decilitres', 'deciliters', 'dl'], false, 'dl', 'dl', K_VOLUME, 100.0, true),
        $u(['litres', 'liters', 'litre', 'liter', 'l.', 'l'], false, 'l', 'l', K_VOLUME, 1000.0, true),
        $u(['ounces', 'ounce', 'oz.', 'oz'], false, 'oz', 'oz', K_WEIGHT, 28.3495, false),
        $u(['pounds', 'pound', 'lbs.', 'lbs', 'lb.', 'lb'], false, 'lb', 'lb', K_WEIGHT, 453.592, false),
        $u(['kilograms', 'kilogram', 'kilos', 'kilo', 'kg.', 'kg'], false, 'kg', 'kg', K_WEIGHT, 1000.0, true),
        $u(['grams', 'gram', 'gr.', 'g.'], false, 'g', 'g', K_WEIGHT, 1.0, true),
        $u(['g'], true, 'g', 'g', K_WEIGHT, 1.0, true),
        $u(['cloves', 'clove', 'gousses', 'gousse'], false, 'clove', 'cloves', K_OTHER, 1.0, false),
        $u(['cans', 'can', 'boîtes', 'boîte'], false, 'can', 'cans', K_OTHER, 1.0, false),
        $u(['packages', 'package', 'pkgs.', 'pkgs', 'pkg.', 'pkg'], false, 'package', 'packages', K_OTHER, 1.0, false),
        $u(['sticks', 'stick'], false, 'stick', 'sticks', K_OTHER, 1.0, false),
        $u(['slices', 'slice'], false, 'slice', 'slices', K_OTHER, 1.0, false),
        $u(['sprigs', 'sprig'], false, 'sprig', 'sprigs', K_OTHER, 1.0, false),
        $u(['bunches', 'bunch'], false, 'bunch', 'bunches', K_OTHER, 1.0, false),
        $u(['cartons', 'carton'], false, 'carton', 'cartons', K_OTHER, 1.0, false),
        $u(['jars', 'jar'], false, 'jar', 'jars', K_OTHER, 1.0, false),
        $u(['bottles', 'bottle'], false, 'bottle', 'bottles', K_OTHER, 1.0, false),
        $u(['envelopes', 'envelope'], false, 'envelope', 'envelopes', K_OTHER, 1.0, false),
        $u(['packets', 'packet'], false, 'packet', 'packets', K_OTHER, 1.0, false),
        $u(['heads', 'head'], false, 'head', 'heads', K_OTHER, 1.0, false),
        $u(['pinches', 'pinch', 'pincées', 'pincée'], false, 'pinch', 'pinches', K_OTHER, 1.0, false),
        $u(['dashes', 'dash'], false, 'dash', 'dashes', K_OTHER, 1.0, false),
        $u(['pieces', 'piece'], false, 'piece', 'pieces', K_OTHER, 1.0, false),
        $u(['boxes', 'box'], false, 'box', 'boxes', K_OTHER, 1.0, false),
        $u(['bags', 'bag'], false, 'bag', 'bags', K_OTHER, 1.0, false),
        $u(['containers', 'container'], false, 'container', 'containers', K_OTHER, 1.0, false),
        $u(['loaves', 'loaf'], false, 'loaf', 'loaves', K_OTHER, 1.0, false),
        $u(['stalks', 'stalk'], false, 'stalk', 'stalks', K_OTHER, 1.0, false),
        $u(['handfuls', 'handful'], false, 'handful', 'handfuls', K_OTHER, 1.0, false),
        $u(['drops', 'drop'], false, 'drop', 'drops', K_OTHER, 1.0, false),
    ];
    return $t;
}

/** All [alias, unit] pairs, longest first, so "tablespoons" wins over "t". */
function unit_aliases(): array
{
    static $a = null;
    if ($a === null) {
        $a = [];
        foreach (units_table() as $u) {
            foreach ($u['aliases'] as $al) {
                $a[] = [$al, $u];
            }
        }
        // Stable sort by byte length, descending (like Rust's sort_by).
        $idx = array_keys($a);
        usort($idx, fn($x, $y) => (strlen($a[$y][0]) <=> strlen($a[$x][0])) ?: ($x <=> $y));
        $a = array_map(fn($i) => $a[$i], $idx);
    }
    return $a;
}

/** Lowercase, including accented letters (without mbstring). */
function lower(string $s): string
{
    if (function_exists('mb_strtolower')) {
        return mb_strtolower($s, 'UTF-8');
    }
    return strtr(strtolower($s), [
        'À' => 'à', 'Â' => 'â', 'Ä' => 'ä', 'Ç' => 'ç', 'É' => 'é', 'È' => 'è', 'Ê' => 'ê', 'Ë' => 'ë', 'Î' => 'î', 'Ï' => 'ï',
        'Ô' => 'ô', 'Ö' => 'ö', 'Ù' => 'ù', 'Û' => 'û', 'Ü' => 'ü', 'Ñ' => 'ñ', 'Á' => 'á', 'Í' => 'í', 'Ó' => 'ó', 'Ú' => 'ú', 'Œ' => 'œ',
    ]);
}

const FRAC_CHARS = [
    '½' => 0.5, '¼' => 0.25, '¾' => 0.75, '⅓' => 1 / 3, '⅔' => 2 / 3, '⅛' => 0.125, '⅜' => 0.375, '⅝' => 0.625, '⅞' => 0.875,
    '⅕' => 0.2, '⅖' => 0.4, '⅗' => 0.6, '⅘' => 0.8, '⅙' => 1 / 6, '⅚' => 5 / 6,
];

/** The first character of $s (UTF-8), or ''. */
function first_char(string $s): string
{
    if ($s === '') {
        return '';
    }
    return preg_match('/^./su', $s, $m) ? $m[0] : $s[0];
}

function digits_at(string $s, int $from = 0): int
{
    $n = 0;
    $len = strlen($s);
    while ($from + $n < $len && ctype_digit($s[$from + $n])) {
        $n++;
    }
    return $n;
}

/** "½" or "3/4" only. Returns [value, bytes] or null. */
function parse_fraction(string $s): ?array
{
    $c = first_char($s);
    if ($c !== '' && isset(FRAC_CHARS[$c])) {
        return [FRAC_CHARS[$c], strlen($c)];
    }
    $num = digits_at($s);
    if ($num === 0 || ($s[$num] ?? '') !== '/') {
        return null;
    }
    $den = digits_at($s, $num + 1);
    if ($den === 0) {
        return null;
    }
    $n = (float) substr($s, 0, $num);
    $d = (float) substr($s, $num + 1, $den);
    if ($d == 0.0) {
        return null;
    }
    return [$n / $d, $num + 1 + $den];
}

/** "2", "1.5", "½", "3/4", "1½", "1 1/2", "1-1/2", "1 ½". */
function parse_number(string $s): ?array
{
    if (($f = parse_fraction($s)) !== null) {
        return $f;
    }
    $int = digits_at($s);
    if ($int === 0) {
        return null;
    }
    $end = $int;
    $v = (float) substr($s, 0, $int);
    if (($s[$end] ?? '') === '.') {
        $d = digits_at($s, $end + 1);
        if ($d > 0) {
            return [(float) substr($s, 0, $end + 1 + $d), $end + 1 + $d];
        }
    }
    $rest = substr($s, $end);
    $c = first_char($rest);
    if ($c !== '' && isset(FRAC_CHARS[$c])) {
        return [$v + FRAC_CHARS[$c], $end + strlen($c)];
    }
    foreach ([' ', '-', '–', '—', "\u{a0}"] as $sep) {
        if (str_starts_with($rest, $sep)) {
            $f = parse_fraction(substr($rest, strlen($sep)));
            if ($f !== null && $f[0] < 1.0) {
                return [$v + $f[0], $end + strlen($sep) + $f[1]];
            }
        }
    }
    return [$v, $end];
}

/** Quantity at the start of $s, with an optional range: [low, high|null, bytes] or null. */
function parse_qty(string $s): ?array
{
    $p = parse_number($s);
    if ($p === null) {
        // "a pinch", "an envelope", "one egg"
        $lowerS = strtolower($s);
        $words = [['a ', 1.0], ['an ', 1.0], ['une ', 1.0], ['un ', 1.0], ['one ', 1.0], ['two ', 2.0], ['three ', 3.0], ['four ', 4.0], ['five ', 5.0], ['six ', 6.0], ['half ', 0.5]];
        foreach ($words as [$w, $v]) {
            if (str_starts_with($lowerS, $w)) {
                $after = substr($s, strlen($w) - 1);
                if (in_array($w, ['a ', 'an ', 'une ', 'un '], true) && match_unit(ltrim($after)) === null) {
                    return null;
                }
                return [$v, null, strlen($w) - 1];
            }
        }
        return null;
    }
    [$lo, $n] = $p;
    $rest = substr($s, $n);
    $trimmed = ltrim($rest);
    $skipped = strlen($rest) - strlen($trimmed);
    foreach (['-', '–', '—', 'to '] as $sep) {
        if (str_starts_with($trimmed, $sep)) {
            $after = substr($trimmed, strlen($sep));
            $afterT = ltrim($after);
            $q = parse_number($afterT);
            if ($q !== null && $q[0] > $lo) {
                $used = $n + $skipped + strlen($sep) + (strlen($after) - strlen($afterT)) + $q[1];
                return [$lo, $q[0], $used];
            }
        }
    }
    return [$lo, null, $n];
}

/** [unit, bytes] or null. */
function match_unit(string $s): ?array
{
    foreach (unit_aliases() as [$alias, $unit]) {
        $n = strlen($alias);
        if (strlen($s) < $n) {
            continue;
        }
        $head = substr($s, 0, $n);
        $hit = $unit['cs'] ? $head === $alias : lower($head) === lower($alias);
        if (!$hit) {
            continue;
        }
        // Must end at a word boundary ("l" must not match "large").
        $next = first_char(substr($s, $n));
        if (str_ends_with($alias, '.') || $next === '' || !preg_match('/^[\p{L}\p{N}]$/u', $next)) {
            return [$unit, $n];
        }
    }
    return null;
}

const DESCRIPTORS = [
    'large', 'medium', 'small', 'extra-large', 'extra', 'jumbo', 'fresh', 'freshly', 'chopped', 'minced', 'diced', 'sliced', 'grated',
    'finely', 'coarsely', 'thinly', 'roughly', 'packed', 'firmly', 'lightly', 'softened', 'melted', 'cold', 'warm', 'hot', 'beaten',
    'slightly', 'sifted', 'cubed', 'crushed', 'peeled', 'heaping', 'heaped', 'level', 'scant', 'good', 'about', 'approximately',
    'uncooked', 'cooked', 'drained', 'rinsed', 'shredded', 'whole', 'of',
];

const DROP_PHRASES = [
    'to taste', 'optional', 'for garnish', 'for serving', 'divided', 'plus more', 'or more', 'if desired', 'as needed',
    'at room temperature', 'room temperature', 'or to taste',
];

function singular_word(string $w): string
{
    $len = strlen($w);
    if ($len > 4 && str_ends_with($w, 'ies')) {
        return substr($w, 0, $len - 3) . 'y';
    }
    if ($len > 4 && str_ends_with($w, 'oes')) {
        return substr($w, 0, $len - 2);
    }
    foreach (['ches', 'shes', 'sses', 'xes'] as $es) {
        if (str_ends_with($w, $es)) {
            return substr($w, 0, $len - 2);
        }
    }
    if ($len > 3 && str_ends_with($w, 's') && !str_ends_with($w, 'ss') && !str_ends_with($w, 'us') && !str_ends_with($w, 'is')) {
        return substr($w, 0, $len - 1);
    }
    return $w;
}

/** "Hunt's Tomato Sauce, Italian" -> [name, key] */
function clean_name(string $rest): array
{
    $s = preg_replace('/\([^)]*\)|\(\S*/u', ' ', $rest);
    foreach ([',', ';', ' - ', ' – ', ' — ', ' -- '] as $cut) {
        $i = strpos($s, $cut);
        if ($i !== false) {
            $s = substr($s, 0, $i);
        }
    }
    $s = lower($s);
    foreach (DROP_PHRASES as $p) {
        $s = str_replace($p, ' ', $s);
    }
    $s = str_replace('freshly ground', ' ', $s);
    $words = [];
    foreach (preg_split('/\s+/u', $s, -1, PREG_SPLIT_NO_EMPTY) as $w) {
        $w = trim($w, '.,:;!*');
        if ($w !== '') {
            $words[] = $w;
        }
    }
    while ($words && (in_array($words[0], DESCRIPTORS, true) || $words[0] === 'de')) {
        array_shift($words);
    }
    while ($words && in_array(end($words), ['or', 'and', 'of'], true)) {
        array_pop($words);
    }
    $name = implode(' ', $words);
    $key = $words;
    if ($key) {
        $key[count($key) - 1] = singular_word($key[count($key) - 1]);
    }
    return [$name, implode(' ', $key)];
}

function is_liquid(string $name): bool
{
    $yes = '/\b(water|milk|buttermilk|cream|half-and-half|half and half|oil|broth|stock|juice|vinegar|wine|beer|extract|vanilla|syrup|honey|molasses|liqueur|rum|brandy|bourbon|whiskey|vodka|coffee|tea|soy sauce|worcestershire|sauce|liquid|bouillon|espresso|lemonade|club soda|cider)\b/u';
    $no = '/\b(cream cheese|sour cream|ice cream|cream of tartar|milk chocolate|chocolate|powder|powdered|crackers|crumbs|flakes|tea bags?|baking soda|baking powder)\b/u';
    return preg_match($yes, $name) === 1 && preg_match($no, $name) !== 1;
}

/** Read one ingredient line. Null for headings and blank lines. */
function parse_ingredient(string $line): ?array
{
    $t = trim($line);
    if ($t === '' || str_starts_with($t, '#')) {
        return null;
    }
    $t = ltrim(preg_replace('/^[-*•·]+/u', '', $t));
    $text = $t;
    $pos = 0;
    $qty = null;
    $qtyHi = null;
    $unit = null;
    $q = parse_qty($t);
    if ($q !== null) {
        [$qty, $qtyHi, $pos] = $q;
        $rest = substr($t, $pos);
        $tr = ltrim($rest);
        $pos += strlen($rest) - strlen($tr);
        $rest = $tr;
        // Package size between quantity and unit: "2 (15-oz.) cans".
        // Old scans sometimes lose the ")": then skip just that one word.
        if (str_starts_with($rest, '(')) {
            $close = strpos($rest, ')');
            $close = $close !== false ? $close + 1 : strpos($rest, ' ');
            if ($close !== false) {
                $pos += $close;
                $rest = substr($t, $pos);
                $tr = ltrim($rest);
                $pos += strlen($rest) - strlen($tr);
                $rest = $tr;
            }
        }
        $m = match_unit($rest);
        if ($m !== null) {
            [$unit, $n] = $m;
            $pos += $n;
            $r2 = substr($t, $pos);
            $tr = ltrim($r2);
            $pos += strlen($r2) - strlen($tr);
            $lw = lower($tr);
            foreach (['of ', 'de ', "d'", 'd’'] as $of) {
                if (str_starts_with($lw, $of)) {
                    $pos += strlen($of);
                    break;
                }
            }
        }
    }
    [$name, $key] = clean_name(substr($t, $pos));
    // "12 oz. can evaporated milk": the container word isn't part of the name.
    if ($unit !== null) {
        foreach (['can ', 'cans ', 'jar ', 'jars ', 'package ', 'packages ', 'bottle ', 'box ', 'bag ', 'carton ', 'container '] as $c) {
            if (str_starts_with($name, $c) && str_starts_with($key, $c)) {
                $name = substr($name, strlen($c));
                $key = substr($key, strlen($c));
                break;
            }
        }
    }
    $liquid = is_liquid($name) || ($unit !== null && $unit['singular'] === 'fl oz');
    return ['text' => $text, 'qty' => $qty, 'qty_hi' => $qtyHi, 'unit' => $unit, 'rest_at' => $pos, 'name' => $name, 'key' => $key, 'liquid' => $liquid];
}

// ---------- number formatting ----------

const SNAPS = [0.0, 0.125, 0.25, 1 / 3, 0.375, 0.5, 0.625, 2 / 3, 0.75, 0.875];

/** Nearest of $opts to $f (first one wins ties, like Rust's min_by). */
function nearest(array $opts, float $f): float
{
    $best = $opts[0];
    foreach ($opts as $o) {
        if (abs($o - $f) < abs($best - $f)) {
            $best = $o;
        }
    }
    return $best;
}

/** The value fraction() would show (nearest eighth or third), as a number. */
function snap(float $v): float
{
    $whole = floor($v);
    return $whole + nearest([...SNAPS, 1.0], $v - $whole);
}

/** The largest clean amount (eighths and thirds) not above $v. */
function snap_down(float $v): float
{
    $whole = floor($v);
    $f = $v - $whole;
    $best = 0.0;
    foreach (SNAPS as $o) {
        if ($o <= $f + 1e-9) {
            $best = max($best, $o);
        }
    }
    return $whole + $best;
}

/** 1.5 -> "1 ½", 0.333 -> "⅓", 2.0 -> "2" */
function fraction(float $v): string
{
    $whole = floor($v);
    $f = $v - $whole;
    $syms = ['0' => '', '0.125' => '⅛', '0.25' => '¼', '0.33333333333333' => '⅓', '0.375' => '⅜', '0.5' => '½', '0.625' => '⅝', '0.66666666666667' => '⅔', '0.75' => '¾', '0.875' => '⅞'];
    $best = nearest([...SNAPS, 1.0], $f);
    $sym = $best == 1.0 ? '' : $syms[(string) round($best, 14)];
    if ($best == 1.0) {
        $whole += 1;
    }
    $w = (int) $whole;
    if ($w === 0) {
        return $sym === '' ? '0' : $sym;
    }
    return $sym === '' ? (string) $w : "$w $sym";
}

/** Round half away from zero, like Rust's f64::round. */
function rround(float $v): float
{
    return $v < 0 ? -floor(-$v + 0.5) : floor($v + 0.5);
}

function metric_number(float $v): string
{
    if ($v < 10.0) {
        $r = rround($v * 2.0) / 2.0;
    } elseif ($v < 30.0) {
        $r = rround($v);
    } else {
        // nearest 5 keeps can and package sizes recognizable (15 oz -> 425 g)
        $r = rround($v / 5.0) * 5.0;
    }
    return $r == floor($r) ? (string) (int) $r : sprintf('%.1f', $r);
}

function big_metric(float $v): string
{
    $s = sprintf('%.2f', rround($v * 100.0) / 100.0);
    return rtrim(rtrim($s, '0'), '.');
}

/** Grams or millilitres -> "450 g", "1.2 kg", "250 ml", "1.5 l" */
function metric_amount(float $base, string $kind): string
{
    [$small, $big] = $kind === K_WEIGHT ? ['g', 'kg'] : ['ml', 'l'];
    return $base >= 1000.0 ? big_metric($base / 1000.0) . " $big" : metric_number($base) . " $small";
}

/** Grams or millilitres -> "3 ½ oz", "1 ¼ lb", "⅔ cup", "2 tbsp" */
function us_amount(float $base, string $kind): string
{
    if ($kind === K_WEIGHT) {
        $oz = $base / 28.3495;
        if ($oz < 16.0) {
            return fraction(rround($oz * 4.0) / 4.0) . ' oz';
        }
        return fraction(rround(($oz / 16.0) * 4.0) / 4.0) . ' lb';
    }
    $tsp = $base / 4.92892;
    if ($tsp < 2.9) {
        return fraction($tsp) . ' tsp';
    }
    $tbsp = $base / 14.7868;
    if ($tbsp < 3.9) {
        return fraction($tbsp) . ' tbsp';
    }
    $cups = $base / 236.588;
    $near = snap($cups);
    if (abs(($near - $cups) * 16.0) < 0.5) {
        return fraction($near) . ' ' . ($near > 1.0 ? 'cups' : 'cup');
    }
    $down = snap_down($cups);
    $left = ($cups - $down) * 16.0;
    return fraction($down) . ' ' . ($down > 1.0 ? 'cups' : 'cup') . ' + ' . fraction($left) . ' tbsp';
}

/** An amount as written, tidied: "2 ¼ cups"; counts as just the number. */
function as_written(float $v, ?array $unit): string
{
    $n = ($unit !== null && $unit['metric']) ? metric_number($v) : fraction($v);
    return $unit === null ? $n : $n . ' ' . ($v > 1.0 ? $unit['plural'] : $unit['singular']);
}

/** The amount in $target units, or null when it shouldn't convert. */
function convert_amount(float $v, array $unit, bool $liquid, string $target): ?string
{
    $base = $v * $unit['factor'];
    if ($unit['kind'] === K_WEIGHT && !$unit['metric'] && $target === METRIC) {
        return metric_amount($base, K_WEIGHT);
    }
    if ($unit['kind'] === K_WEIGHT && $unit['metric'] && $target === US) {
        return us_amount($base, K_WEIGHT);
    }
    // Volumes convert only for liquids; a cup of flour stays a cup.
    if ($unit['kind'] === K_VOLUME && !$unit['metric'] && $target === METRIC && $liquid) {
        return metric_amount($base, K_VOLUME);
    }
    if ($unit['kind'] === K_VOLUME && $unit['metric'] && $target === US) {
        return us_amount($base, K_VOLUME);
    }
    return null;
}

function amount_text(array $ing, ?string $target): ?string
{
    if ($ing['qty'] === null) {
        return null;
    }
    $unit = $ing['unit'];
    $one = function (float $x) use ($unit, $target, $ing): string {
        if ($unit !== null && $target !== null) {
            return convert_amount($x, $unit, $ing['liquid'], $target) ?? as_written($x, $unit);
        }
        return as_written($x, $unit);
    };
    if ($ing['qty_hi'] === null) {
        return $one($ing['qty']);
    }
    $a = $one($ing['qty']);
    $b = $one($ing['qty_hi']);
    // "2–3 cups" rather than "2 cups–3 cups" when the units agree
    $pa = explode(' ', $a, 2);
    $pb = explode(' ', $b, 2);
    if (count($pa) === 2 && count($pb) === 2 && ($pa[1] === $pb[1] || rtrim($pa[1], 's') === rtrim($pb[1], 's'))) {
        return "{$pa[0]}–{$pb[0]} {$pb[1]}";
    }
    return "$a–$b";
}

// ---------- converting text for display ----------

/** One ingredient line in $target measurements (unchanged if nothing applies). */
function convert_line(string $line, string $target): string
{
    $ing = parse_ingredient($line);
    if ($ing === null) {
        return $line;
    }
    $bullet = preg_match('/^\s*[-*•]/u', $line) ? '- ' : '';
    $changes = false;
    if ($ing['qty'] !== null && $ing['unit'] !== null) {
        $changes = convert_amount($ing['qty'], $ing['unit'], $ing['liquid'], $target) !== null
            || ($ing['qty_hi'] !== null && convert_amount($ing['qty_hi'], $ing['unit'], $ing['liquid'], $target) !== null);
    }
    $body = $changes ? (amount_text($ing, $target) ?? '') . ' ' . substr($ing['text'], $ing['rest_at']) : $ing['text'];
    return $bullet . convert_text($body, $target);
}

function convert_ingredients(string $text, string $target): string
{
    $out = [];
    foreach (explode("\n", $text) as $l) {
        $tl = trim($l);
        $out[] = ($tl === '' || str_starts_with($tl, '#')) ? $l : convert_line($l, $target);
    }
    return implode("\n", $out);
}

function f_to_c(float $f): string
{
    return ((int) rround((($f - 32.0) * 5.0 / 9.0) / 5.0) * 5) . '°C';
}

function c_to_f(float $c): string
{
    return ((int) rround(($c * 9.0 / 5.0 + 32.0) / 25.0) * 25) . '°F';
}

/** Oven temperatures, amounts and pan sizes in free text (steps, notes, facts). */
function convert_text(string $text, string $target): string
{
    $num = fn(array $c, int $i): ?float => (isset($c[$i]) && $c[$i] !== '') ? (float) $c[$i] : null;
    if ($target === METRIC) {
        $s = preg_replace_callback('/(\d+(?:\.\d+)?(?:\s+\d+\/\d+)?|\d+\/\d+|\d*[½¼¾⅓⅔⅛])[\s-]*(fl\.?\s?oz|ounces|ounce|oz|pounds|pound|lbs|lb)\b\.?/u', function ($c) {
            $v = parse_number(trim($c[1]))[0] ?? 0.0;
            $u = lower($c[2]);
            if (str_starts_with($u, 'fl')) {
                return metric_amount($v * 29.5735, K_VOLUME);
            }
            if (str_starts_with($u, 'l') || str_starts_with($u, 'pound')) {
                return metric_amount($v * 453.592, K_WEIGHT);
            }
            return metric_amount($v * 28.3495, K_WEIGHT);
        }, $text);
        $s = preg_replace_callback('/(\d{2,3})(?:\s*°\s*F|\s*º\s*F|\s*degrees?\s*F(?:ahrenheit)?|\s+F)\b/u', fn($c) => f_to_c($num($c, 1) ?? 0.0), $s);
        // "Bake in 425° oven": a bare three-digit degree reading is Fahrenheit.
        $s = preg_replace_callback('/(\d{3})\s*°/u', function ($c) use ($num) {
            $v = $num($c, 1) ?? 0.0;
            return ($v >= 200.0 && $v <= 550.0) ? f_to_c($v) : $c[0];
        }, $s);
        $s = preg_replace_callback('/(\d+(?:\.\d+)?)\s*[x×]\s*(\d+(?:\.\d+)?)(?:\s*[x×]\s*(\d+(?:\.\d+)?))?\s*[- ]?\s*(?:inches|inch|in\.|")/u', function ($c) use ($num) {
            $dims = [];
            for ($i = 1; $i <= 3; $i++) {
                if (($v = $num($c, $i)) !== null) {
                    $dims[] = (string) (int) rround($v * 2.54);
                }
            }
            return implode('×', $dims) . ' cm';
        }, $s);
        return preg_replace_callback('/(\d+(?:\.\d+)?[½¼¾⅓⅔⅛]?|[½¼¾⅓⅔⅛])\s*[- ]?\s*(?:inches|inch|in\.)/u', function ($c) {
            $v = parse_number($c[1])[0] ?? 0.0;
            return ((int) rround($v * 2.54)) . ' cm';
        }, $s);
    }
    $s = preg_replace_callback('/(\d+(?:[.,]\d+)?)[\s-]*(millilitres|milliliters|millilitre|milliliter|ml|mL|litres|liters|litre|liter|kilograms|kilogram|kg|grams|gram|g|l|L)\b\.?/u', function ($c) {
        $v = (float) str_replace(',', '.', $c[1]);
        $u = lower($c[2]);
        return match (true) {
            in_array($u, ['g', 'gram', 'grams'], true) => us_amount($v, K_WEIGHT),
            in_array($u, ['kg', 'kilogram', 'kilograms'], true) => us_amount($v * 1000.0, K_WEIGHT),
            in_array($u, ['l', 'litre', 'liter', 'litres', 'liters'], true) => us_amount($v * 1000.0, K_VOLUME),
            default => us_amount($v, K_VOLUME),
        };
    }, $text);
    $s = preg_replace_callback('/(\d{2,3})(?:\s*°\s*C|\s*º\s*C|\s*degrees?\s*C(?:elsius)?|\s+C)\b/u', fn($c) => c_to_f($num($c, 1) ?? 0.0), $s);
    $s = preg_replace_callback('/(\d+)\s*[x×]\s*(\d+)(?:\s*[x×]\s*(\d+))?\s*cm\b/u', function ($c) use ($num) {
        $dims = [];
        for ($i = 1; $i <= 3; $i++) {
            if (($v = $num($c, $i)) !== null) {
                $dims[] = fraction(rround($v / 2.54 * 2.0) / 2.0);
            }
        }
        return implode('×', $dims) . ' in';
    }, $s);
    return preg_replace_callback('/(\d+(?:\.\d+)?)\s*cm\b/u', fn($c) => fraction(rround(($num($c, 1) ?? 0.0) / 2.54 * 2.0) / 2.0) . ' in', $s);
}

/** "flour, butter, eggs" for list view. */
function ingredient_names(string $ingredients): string
{
    $seen = [];
    $out = [];
    foreach (explode("\n", $ingredients) as $line) {
        $i = parse_ingredient($line);
        if ($i !== null && $i['name'] !== '' && !in_array($i['key'], $seen, true)) {
            $seen[] = $i['key'];
            $out[] = $i['name'];
        }
    }
    return implode(', ', $out);
}

// ---------- shopping lists (a group's ingredient list) ----------

/**
 * Merge the ingredients of several recipes: one row per ingredient, sorted.
 * $recipes is [[title, ingredients text], ...]. Rows: name, key, recipes, total.
 */
function shopping_list(array $recipes, string $target): array
{
    $map = [];
    foreach ($recipes as [$title, $text]) {
        foreach (explode("\n", $text) as $line) {
            $ing = parse_ingredient($line);
            if ($ing === null || $ing['name'] === '') {
                continue;
            }
            $k = $ing['key'];
            $map[$k] ??= ['name' => $ing['name'], 'key' => $k, 'uses' => [], 'weight' => 0.0, 'liquid' => 0.0, 'solid' => 0.0, 'count' => 0.0, 'others' => [], 'any' => false];
            $a = amount_text($ing, $target);
            $map[$k]['uses'][] = $a !== null ? "$title ($a)" : $title;
            if ($ing['qty'] === null) {
                continue;
            }
            $v = $ing['qty_hi'] ?? $ing['qty']; // buy enough for the top of a range
            $map[$k]['any'] = true;
            $u = $ing['unit'];
            if ($u === null) {
                $map[$k]['count'] += $v;
            } elseif ($u['kind'] === K_WEIGHT) {
                $map[$k]['weight'] += $v * $u['factor'];
            } elseif ($u['kind'] === K_VOLUME && ($ing['liquid'] || $u['metric'])) {
                $map[$k]['liquid'] += $v * $u['factor'];
            } elseif ($u['kind'] === K_VOLUME) {
                $map[$k]['solid'] += $v * $u['factor'];
            } else {
                $map[$k]['others'][$u['singular']] ??= [0.0, $u];
                $map[$k]['others'][$u['singular']][0] += $v;
            }
        }
    }
    ksort($map, SORT_STRING);
    $rows = [];
    foreach ($map as $a) {
        $parts = [];
        if ($a['weight'] > 0) {
            $parts[] = $target === METRIC ? metric_amount($a['weight'], K_WEIGHT) : us_amount($a['weight'], K_WEIGHT);
        }
        if ($a['liquid'] > 0) {
            $parts[] = $target === METRIC ? metric_amount($a['liquid'], K_VOLUME) : us_amount($a['liquid'], K_VOLUME);
        }
        if ($a['solid'] > 0) {
            $parts[] = us_amount($a['solid'], K_VOLUME);
        }
        ksort($a['others'], SORT_STRING);
        foreach ($a['others'] as [$v, $u]) {
            $parts[] = fraction($v) . ' ' . ($v > 1.0 ? $u['plural'] : $u['singular']);
        }
        if ($a['count'] > 0) {
            $parts[] = fraction($a['count']);
        }
        $rows[] = ['name' => $a['name'], 'key' => $a['key'], 'recipes' => implode(', ', $a['uses']), 'total' => $a['any'] ? implode(' + ', $parts) : ''];
    }
    return $rows;
}

/** Which system a recipe is mostly written in (by its ingredient units). */
function written_in(string $ingredients): string
{
    $metric = 0;
    $us = 0;
    foreach (explode("\n", $ingredients) as $line) {
        $i = parse_ingredient($line);
        if ($i !== null && $i['unit'] !== null && $i['unit']['kind'] !== K_OTHER) {
            $i['unit']['metric'] ? $metric++ : $us++;
        }
    }
    return $metric > $us ? METRIC : US;
}
