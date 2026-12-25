<?php
declare(strict_types=1);

session_start();

$apiBase = rtrim(getenv('ONEIMG_API') ?: 'http://127.0.0.1:18090', '/');
$token = $_SESSION['oneimg_token'] ?? null;

function api_request(
    string $method,
    string $path,
    ?array $json = null,
    ?string $token = null,
    ?array $file = null
): array {
    global $apiBase;
    $curl = curl_init($apiBase . $path);
    $headers = ['Accept: application/json'];
    if ($token) {
        $headers[] = 'Authorization: Bearer ' . $token;
    }
    curl_setopt($curl, CURLOPT_RETURNTRANSFER, true);
    curl_setopt($curl, CURLOPT_CUSTOMREQUEST, $method);
    if ($file) {
        $payload = ['file' => new CURLFile($file['tmp_name'], $file['type'], $file['name'])];
        curl_setopt($curl, CURLOPT_POSTFIELDS, $payload);
    } elseif ($json !== null) {
        $headers[] = 'Content-Type: application/json';
        curl_setopt($curl, CURLOPT_POSTFIELDS, json_encode($json, JSON_UNESCAPED_UNICODE));
    }
    curl_setopt($curl, CURLOPT_HTTPHEADER, $headers);
    $body = curl_exec($curl);
    $status = curl_getinfo($curl, CURLINFO_HTTP_CODE);
    $error = curl_error($curl);
    curl_close($curl);
    if ($body === false) {
        return ['ok' => false, 'status' => 0, 'data' => ['message' => $error]];
    }
    $data = json_decode($body, true);
    return ['ok' => $status >= 200 && $status < 300, 'status' => $status, 'data' => $data ?: []];
}

function api_raw(string $path, ?string $token = null): array
{
    global $apiBase;
    $curl = curl_init($apiBase . $path);
    $headers = ['Accept: */*'];
    if ($token) {
        $headers[] = 'Authorization: Bearer ' . $token;
    }
    curl_setopt($curl, CURLOPT_RETURNTRANSFER, true);
    curl_setopt($curl, CURLOPT_HTTPHEADER, $headers);
    $body = curl_exec($curl);
    $status = curl_getinfo($curl, CURLINFO_HTTP_CODE);
    $contentType = curl_getinfo($curl, CURLINFO_CONTENT_TYPE);
    curl_close($curl);
    return [
        'ok' => $body !== false && $status >= 200 && $status < 300,
        'status' => $status,
        'body' => $body === false ? '' : $body,
        'content_type' => is_string($contentType) ? $contentType : 'application/octet-stream',
    ];
}

if (isset($_GET['logout'])) {
    if ($token) {
        api_request('POST', '/api/v2/auth/logout', null, $token);
    }
    $_SESSION = [];
    session_destroy();
    header('Location: /');
    exit;
}

if (isset($_GET['photo']) && $token) {
    $image = api_raw(
        '/api/v2/user/photos/' . rawurlencode((string)$_GET['photo']) . '/thumbnail',
        $token
    );
    if ($image['ok']) {
        header('Content-Type: ' . $image['content_type']);
        echo $image['body'];
        exit;
    }
    http_response_code($image['status'] ?: 404);
    exit;
}

$message = null;
if ($_SERVER['REQUEST_METHOD'] === 'POST') {
    $action = $_POST['action'] ?? '';
    if ($action === 'login') {
        $result = api_request('POST', '/api/v2/auth/login', [
            'email' => $_POST['email'] ?? '',
            'password' => $_POST['password'] ?? '',
        ]);
        if ($result['ok']) {
            $_SESSION['oneimg_token'] = $result['data']['token'] ?? null;
            $token = $_SESSION['oneimg_token'];
            $message = '登录成功';
        } else {
            $message = $result['data']['message'] ?? '登录失败';
        }
    }
    if ($action === 'register') {
        $result = api_request('POST', '/api/v2/auth/register', [
            'email' => $_POST['email'] ?? '',
            'password' => $_POST['password'] ?? '',
            'name' => $_POST['name'] ?? null,
        ]);
        if ($result['ok']) {
            $_SESSION['oneimg_token'] = $result['data']['token'] ?? null;
            $token = $_SESSION['oneimg_token'];
            $message = '注册成功';
        } else {
            $message = $result['data']['message'] ?? '注册失败';
        }
    }
    if ($action === 'upload' && $token && isset($_FILES['file'])) {
        $result = api_request('POST', '/api/v2/user/photos/upload', null, $token, $_FILES['file']);
        $message = $result['ok'] ? '上传成功' : ($result['data']['message'] ?? '上传失败');
    }
    if ($action === 'album' && $token) {
        $result = api_request('POST', '/api/v2/user/albums', ['name' => $_POST['name'] ?? ''], $token);
        $message = $result['ok'] ? '相册已创建' : ($result['data']['message'] ?? '创建失败');
    }
    if ($action === 'share' && $token) {
        $result = api_request('POST', '/api/v2/user/shares', [
            'photo_id' => $_POST['photo_id'] ?? '',
        ], $token);
        $message = $result['ok']
            ? '分享链接：' . ($result['data']['url'] ?? '')
            : ($result['data']['message'] ?? '分享失败');
    }
}

$settings = api_request('GET', '/api/v2/settings/public');
$siteName = $settings['data']['site_name'] ?? 'OneimgPro';
$me = $token ? api_request('GET', '/api/v2/user/me', null, $token) : null;
$photos = $token ? api_request('GET', '/api/v2/user/photos', null, $token) : null;
$albums = $token ? api_request('GET', '/api/v2/user/albums', null, $token) : null;
$stats = $token ? api_request('GET', '/api/v2/user/stats', null, $token) : null;
$license = api_request('GET', '/api/v2/license/status');
?>
<!doctype html>
<html lang="zh-CN">
<head>
    <meta charset="utf-8">
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <title><?= htmlspecialchars($siteName) ?> · OneimgPro</title>
    <style>
        :root { color-scheme: light; font-family: system-ui, sans-serif; background: #f6f7fb; color: #172033; }
        body { margin: 0; }
        header { background: #172033; color: white; padding: 16px 24px; display: flex; justify-content: space-between; }
        main { max-width: 960px; margin: 32px auto; padding: 0 20px; }
        .card { background: white; border-radius: 14px; padding: 22px; margin-bottom: 18px; box-shadow: 0 8px 30px #17203312; }
        input, button { padding: 10px 12px; border-radius: 8px; border: 1px solid #ccd3e0; }
        button { background: #315efb; color: white; border: 0; cursor: pointer; }
        .row { display: flex; gap: 10px; flex-wrap: wrap; align-items: center; }
        .muted { color: #667085; font-size: 14px; }
        .grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(180px, 1fr)); gap: 14px; }
        .photo { background: #f1f4fa; border-radius: 10px; padding: 12px; overflow: hidden; }
        .photo img { width: 100%; height: 120px; object-fit: cover; border-radius: 8px; background: #dde3ef; }
        .photo a { color: #315efb; text-decoration: none; }
        .error { color: #b42318; }
        .brand { display: inline-flex; align-items: center; gap: 10px; }
        .brand img { display: block; width: auto; height: 30px; }
    </style>
    <link rel="icon" type="image/svg+xml" href="logo.svg">
</head>
<body>
<header>
    <div class="brand">
        <img src="logo.svg" alt="">
        <strong>OneimgPro</strong>
    </div>
    <span><?= htmlspecialchars((string)($license['data']['mode'] ?? 'local')) ?> license · v<?= htmlspecialchars((string)($license['data']['version'] ?? '2.5.2')) ?></span>
</header>
<main>
    <?php if ($message): ?><p class="muted"><?= htmlspecialchars($message) ?></p><?php endif; ?>
    <?php if (!$me || !($me['ok'] ?? false)): ?>
        <section class="card">
            <h1>登录 OneimgPro</h1>
            <form method="post" class="row">
                <input type="hidden" name="action" value="login">
                <input name="email" type="email" placeholder="邮箱" required>
                <input name="password" type="password" placeholder="密码" required>
                <button>登录</button>
            </form>
            <hr>
            <form method="post" class="row">
                <input type="hidden" name="action" value="register">
                <input name="name" placeholder="名称">
                <input name="email" type="email" placeholder="邮箱" required>
                <input name="password" type="password" placeholder="至少 8 位密码" required>
                <button>注册</button>
            </form>
        </section>
    <?php else: ?>
        <section class="card">
            <div class="row" style="justify-content:space-between">
                <div><strong><?= htmlspecialchars((string)$me['data']['name']) ?></strong><div class="muted"><?= htmlspecialchars((string)$me['data']['email']) ?></div></div>
                <a href="?logout=1">退出</a>
            </div>
            <div class="muted" style="margin-top:12px">
                图片 <?= (int)($stats['data']['photos'] ?? 0) ?> ·
                相册 <?= (int)($stats['data']['albums'] ?? 0) ?> ·
                分享 <?= (int)($stats['data']['shares'] ?? 0) ?>
            </div>
        </section>
        <section class="card">
            <h2>上传图片</h2>
            <form method="post" enctype="multipart/form-data" class="row">
                <input type="hidden" name="action" value="upload">
                <input type="file" name="file" required>
                <button>上传</button>
            </form>
        </section>
        <section class="card">
            <h2>创建相册</h2>
            <form method="post" class="row">
                <input type="hidden" name="action" value="album">
                <input name="name" placeholder="相册名称" required>
                <button>创建</button>
            </form>
            <div class="muted" style="margin-top:12px">
                <?php foreach (($albums['data']['data'] ?? []) as $album): ?>
                    <span style="margin-right:12px"><?= htmlspecialchars((string)$album['name']) ?></span>
                <?php endforeach; ?>
            </div>
        </section>
        <section class="card">
            <h2>创建分享</h2>
            <form method="post" class="row">
                <input type="hidden" name="action" value="share">
                <select name="photo_id" required>
                    <?php foreach (($photos['data']['data'] ?? []) as $photo): ?>
                        <option value="<?= htmlspecialchars((string)$photo['id']) ?>"><?= htmlspecialchars((string)$photo['filename']) ?></option>
                    <?php endforeach; ?>
                </select>
                <button>生成分享链接</button>
            </form>
        </section>
        <section class="card">
            <h2>我的图片</h2>
            <div class="grid">
                <?php foreach (($photos['data']['data'] ?? []) as $photo): ?>
                    <div class="photo">
                        <img src="?photo=<?= htmlspecialchars(rawurlencode((string)$photo['id'])) ?>" alt="">
                        <div><?= htmlspecialchars((string)$photo['filename']) ?></div>
                        <div class="muted"><?= (int)$photo['size'] ?> bytes</div>
                    </div>
                <?php endforeach; ?>
            </div>
        </section>
    <?php endif; ?>
</main>
</body>
</html>
