<?php
// One photo from the database, as JPEG. Photos never change once saved (an
// edited photo gets a new id), so browsers may keep them for good.
declare(strict_types=1);
require __DIR__ . '/lib/app.php';

$id = (int) ($_GET['id'] ?? 0);
$etag = '"p' . $id . '"';
if (($_SERVER['HTTP_IF_NONE_MATCH'] ?? '') === $etag) {
    http_response_code(304);
    exit;
}
$st = db()->prepare('SELECT mime, data FROM photos WHERE id = ?');
$st->execute([$id]);
$st->bindColumn(1, $mime);
$st->bindColumn(2, $data, PDO::PARAM_LOB);
if (!$st->fetch(PDO::FETCH_BOUND)) {
    http_response_code(404);
    exit;
}
$bytes = is_resource($data) ? stream_get_contents($data) : (string) $data;
header('Content-Type: ' . ($mime ?: 'image/jpeg'));
header('Content-Length: ' . strlen($bytes));
header('Cache-Control: public, max-age=31536000, immutable');
header('ETag: ' . $etag);
echo $bytes;
