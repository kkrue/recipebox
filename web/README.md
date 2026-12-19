# Recipe Box web viewer (optional)

Recipe Box works perfectly well on its own, with its recipes in a file on your computer. Nothing here is needed to use it.

If you'd like to read your recipes on a phone, a tablet in the kitchen, or any other computer, you can add this small web viewer. Recipe Box keeps its recipes in a PostgreSQL database on a server at home, and the viewer shows them in any web browser. The viewer is read-only: recipes are still added and edited in the Recipe Box app.

What the viewer does:

- Lists and searches your recipes, with category and cuisine filters.
- Shows each recipe with its photos and step-by-step photos, ingredients beside the steps on wide screens.
- Switches between As written, Metric and US.
- Lets you tap ingredients and steps to check them off, and keeps the screen on while you cook (where the browser allows).
- Shows the recipes in your groups and their combined ingredient lists, and the shopping list, with checkboxes for the store.
- Adapts to phones, tablets and computers, and to dark mode.

## Before you start: this part is up to you

Setting up a database server and a web server is ordinary system administration, and every home network is different. These instructions assume you're comfortable with the database and web server you choose, and with the command line on your server.

**You are responsible for setting up, securing and troubleshooting your server.** There are too many combinations of operating systems, database versions, web servers and network setups for us to know or support them all. What's here is what we use, and the steps that matter for any setup.

Please keep it on your home network. Don't open the database or the viewer to the internet.

## What you need

- A computer that stays on, such as a Raspberry Pi or a home server, running:
  - **PostgreSQL** 13 or later. The viewer only reads PostgreSQL. The Recipe Box app can also use MySQL or MariaDB, but the viewer can't.
  - A web server with **PHP 8.1** or later and PHP's PostgreSQL driver (`pdo_pgsql`). Nginx with PHP-FPM and Apache with mod_php both work.
- The `web/recipes` folder from this project.

## The quick way: Debian, Ubuntu or Raspberry Pi OS

If your server runs one of these, PostgreSQL will run on the same machine as the web server, and PHP is already working in your web server, the script `web/setup-debian.sh` does the database part for you.

1. Copy `setup-debian.sh` to the server and run it:

   ```sh
   sudo bash setup-debian.sh
   ```

   It installs PostgreSQL and PHP's PostgreSQL driver. It lets computers on your local network connect, using a password. It creates the database and its two accounts, saves the viewer's login, and prints the details for Recipe Box.

   It works out your local network itself (for example 192.168.0.0/24). To choose a different one, set it like this:

   ```sh
   sudo RECIPEBOX_NETWORK=192.168.1.0/24 bash setup-debian.sh
   ```

   It's safe to run again. Nothing is deleted, but both accounts get new passwords.
2. Copy the `recipes` folder into your web server's site folder, so the viewer is at `http://your-server/recipes/`. See [Installing the viewer](#installing-the-viewer).
3. Connect Recipe Box, as described in [Connecting Recipe Box](#connecting-recipe-box).

## Doing it by hand

These are the steps the script does. Adapt them to your system.

### 1. Install

Install PostgreSQL, and PHP's PostgreSQL driver for your web server. On Debian-family systems the driver is in the package `php-pgsql`. Restart PHP-FPM, or the web server, after installing it.

### 2. Create the database and accounts

There are two accounts:

- **recipebox** is used by the Recipe Box app. It owns the database and creates the tables itself the first time it connects.
- **recipeweb** is used by the viewer. It can only read.

As the PostgreSQL superuser (for example `sudo -u postgres psql`), replace the two passwords and run:

```sql
CREATE ROLE recipebox LOGIN PASSWORD 'choose-a-password';
CREATE ROLE recipeweb LOGIN PASSWORD 'choose-another-password';
CREATE DATABASE recipes OWNER recipebox ENCODING 'UTF8' TEMPLATE template0;
\c recipes
ALTER SCHEMA public OWNER TO recipebox;
REVOKE ALL ON DATABASE recipes FROM PUBLIC;
GRANT CONNECT ON DATABASE recipes TO recipebox, recipeweb;
GRANT USAGE ON SCHEMA public TO recipeweb;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO recipeweb;
-- Tables Recipe Box creates later are readable by the viewer too:
ALTER DEFAULT PRIVILEGES FOR ROLE recipebox IN SCHEMA public GRANT SELECT ON TABLES TO recipeweb;
```

### 3. Let the app connect over the network

Recipe Box runs on other computers, so PostgreSQL has to accept network connections.

In `postgresql.conf`, set:

```
listen_addresses = '*'
```

In `pg_hba.conf`, add a line for your local network, plus one for the viewer if it runs on the same machine:

```
host    recipes    recipebox,recipeweb    192.168.0.0/24    scram-sha-256
host    recipes    recipeweb              127.0.0.1/32      scram-sha-256
```

Then restart PostgreSQL. If the server has a firewall, open port 5432 to your local network only.

### 4. Give the viewer its login

The viewer reads its login from `/etc/recipebox/web.ini`. That file is kept outside the web folder, so a browser can never fetch it.

```ini
host = "127.0.0.1"
port = 5432
dbname = "recipes"
user = "recipeweb"
password = "the recipeweb password"
```

Make the file readable by the web server, and by no one else:

```sh
sudo chown root:www-data /etc/recipebox/web.ini
sudo chmod 640 /etc/recipebox/web.ini
```

The group may not be `www-data` on your system. It's whatever user your web server or PHP-FPM runs as. If PostgreSQL is on another machine, put that machine's address in `host`, and allow it in `pg_hba.conf`.

To keep the file somewhere else, set the environment variable `RECIPEBOX_WEB_INI` for PHP to its full path. With PHP-FPM, that's `env[RECIPEBOX_WEB_INI] = /path/to/web.ini` in the pool settings.

## Installing the viewer

Copy the `recipes` folder (containing `index.php`, `assets/` and `lib/`) into your web server's site folder. For example:

```sh
scp -r web/recipes you@your-server:/var/www/html/
```

Then open `http://your-server/recipes/` in a browser. You can use another folder name, or serve it as the whole site. The viewer uses only relative links, so it works wherever it's placed.

The web server only needs to run `.php` files with PHP, which a working PHP setup already does. The files in `lib/` aren't pages, and opening them shows nothing. If you'd still like them blocked:

- Apache: the included `lib/.htaccess` does it, if your site allows `.htaccess` files.
- Nginx: add `location ~ /recipes/lib/ { deny all; }`.

To update the viewer later, copy the folder again. Do this when you update Recipe Box: a new version sometimes changes how the database is laid out. If the viewer is then too old, it says **"This viewer needs an update"** instead of showing wrong information.

## Connecting Recipe Box

In Recipe Box, open **Settings → Recipe database**:

1. Choose **Server: PostgreSQL**.
2. Enter the server's address, port **5432**, database **recipes**, user **recipebox** and its password.
3. Click **Test Connection**.
4. Tick **Copy my recipes to it**, then click **Switch to This Database**. Recipe Box copies your recipes over and restarts.

The password is kept in your computer's password store, not in a file. More than one computer can use the same database. You can switch back to a file on your computer the same way.

On a phone or tablet, open the viewer and use **Add to Home Screen** (Safari: the Share button; Chrome: the ⋮ menu) to get a Recipe Box icon.

## If something doesn't work

The viewer shows a short message when it can't reach the database. These are the usual causes:

- **"The recipe database settings are missing":** PHP can't read `web.ini`. Check its path, owner and permissions.
- **"Can't reach the recipe database":** PostgreSQL isn't running, the login in `web.ini` is wrong, or `pg_hba.conf` doesn't allow the viewer. PostgreSQL's log (for example `/var/log/postgresql/`) usually says which.
- **A blank page or "File not found":** PHP isn't running for that folder, or the PostgreSQL driver isn't installed. `php -m | grep pdo_pgsql` should print `pdo_pgsql`, and your web server's error log will have the details.
- **Recipe Box can't connect:** check `listen_addresses`, `pg_hba.conf` and any firewall. On a Mac, the first time Recipe Box connects to a device on your network, macOS asks whether to allow it. Allow it, then try again.
- **"This viewer needs an update":** Recipe Box has upgraded its database. Copy the new `recipes` folder to your web server (see [Installing the viewer](#installing-the-viewer)).
- **Some recipes are missing:** the viewer shows finished recipes only, not ones still waiting for the AI or ones that failed. Recipe stubs show only in their groups.

Beyond that, you'll need to work with your own system's documentation. See [Before you start](#before-you-start-this-part-is-up-to-you).
