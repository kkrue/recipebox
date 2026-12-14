#!/bin/bash
# One-time setup of Recipe Box's shared database (and the web viewer's login) on
# Debian, Ubuntu or Raspberry Pi OS, with PostgreSQL on the same machine as the
# web server. Other systems: see web/README.md for the steps done by hand.
# Run with:  sudo bash setup-debian.sh
# Set RECIPEBOX_NETWORK to choose who may connect (default: this machine's local network),
# for example:  sudo RECIPEBOX_NETWORK=192.168.1.0/24 bash setup-debian.sh
#
# - Installs PostgreSQL and PHP's PostgreSQL driver.
# - Lets computers on the local network connect with a password.
# - Creates database "recipes" with two accounts:
#     recipebox  - the Mac app (reads and writes)
#     recipeweb  - the web viewer (read only)
# - Writes the web viewer's login to /etc/recipebox/web.ini (readable only by root and the web server).
# - Prints the recipebox password once, for Recipe Box's Settings.
# Safe to run again: existing accounts get new passwords, nothing is deleted.
set -euo pipefail

if [ "$(id -u)" -ne 0 ]; then
    echo "Please run with sudo:  sudo bash $0" >&2
    exit 1
fi

# The local network this machine is on, e.g. 192.168.0.0/24.
NETWORK="${RECIPEBOX_NETWORK:-$(ip -o -f inet route show scope link | awk '$1 ~ /\// {print $1; exit}')}"
if [ -z "$NETWORK" ]; then
    echo "Couldn't work out the local network. Set it, e.g.:  sudo RECIPEBOX_NETWORK=192.168.1.0/24 bash $0" >&2
    exit 1
fi

echo "== Installing PostgreSQL and the PHP driver (this takes a few minutes)"
apt-get update -qq
DEBIAN_FRONTEND=noninteractive apt-get install -y -qq postgresql php-pgsql >/dev/null

VER=$(pg_lsclusters --no-header | awk 'NR==1 {print $1}')
CONF="/etc/postgresql/$VER/main"
echo "   PostgreSQL $VER, settings in $CONF"

echo "== Allowing connections from the home network ($NETWORK)"
# Listen on all addresses; who may log in is limited by pg_hba.conf below.
sed -i "s/^#\?listen_addresses\s*=.*/listen_addresses = '*'/" "$CONF/postgresql.conf"
if ! grep -q "recipebox-home-network" "$CONF/pg_hba.conf"; then
    printf '\n# recipebox-home-network: Recipe Box app and web viewer\nhost    recipes    recipebox,recipeweb    %s    scram-sha-256\n' "$NETWORK" >> "$CONF/pg_hba.conf"
fi
systemctl restart postgresql

echo "== Creating the database and accounts"
RW_PW=$(openssl rand -base64 18 | tr -d '/+=' | cut -c1-20)
RO_PW=$(openssl rand -base64 18 | tr -d '/+=' | cut -c1-20)
sudo -u postgres psql -q -v ON_ERROR_STOP=1 <<SQL
DO \$\$ BEGIN
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'recipebox') THEN CREATE ROLE recipebox LOGIN; END IF;
  IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'recipeweb') THEN CREATE ROLE recipeweb LOGIN; END IF;
END \$\$;
ALTER ROLE recipebox PASSWORD '$RW_PW';
ALTER ROLE recipeweb PASSWORD '$RO_PW';
SELECT 'CREATE DATABASE recipes OWNER recipebox ENCODING ''UTF8'' TEMPLATE template0'
  WHERE NOT EXISTS (SELECT FROM pg_database WHERE datname = 'recipes') \gexec
SQL
sudo -u postgres psql -q -v ON_ERROR_STOP=1 -d recipes <<SQL
ALTER SCHEMA public OWNER TO recipebox;
REVOKE ALL ON DATABASE recipes FROM PUBLIC;
GRANT CONNECT ON DATABASE recipes TO recipebox, recipeweb;
GRANT USAGE ON SCHEMA public TO recipeweb;
GRANT SELECT ON ALL TABLES IN SCHEMA public TO recipeweb;
-- Tables Recipe Box creates later are readable by the web viewer too.
ALTER DEFAULT PRIVILEGES FOR ROLE recipebox IN SCHEMA public GRANT SELECT ON TABLES TO recipeweb;
SQL

echo "== Saving the web viewer's login"
mkdir -p /etc/recipebox
cat > /etc/recipebox/web.ini <<INI
; Recipe Box web viewer: read-only database login. Written by setup-debian.sh.
host = "127.0.0.1"
port = 5432
dbname = "recipes"
user = "recipeweb"
password = "$RO_PW"
INI
chown root:www-data /etc/recipebox/web.ini
chmod 640 /etc/recipebox/web.ini
# The web viewer connects locally, so allow that too.
if ! grep -q "recipebox-local" "$CONF/pg_hba.conf"; then
    printf 'host    recipes    recipeweb    127.0.0.1/32    scram-sha-256    # recipebox-local\n' >> "$CONF/pg_hba.conf"
    systemctl reload postgresql
fi

echo "== Restarting PHP so it picks up the driver"
systemctl restart "$(systemctl list-units --type=service --no-legend 'php*-fpm.service' | awk '{print $1}' | head -1)"

IP=$(hostname -I | awk '{print $1}')
cat <<DONE

All set. In Recipe Box, open Settings > Recipe database and choose PostgreSQL:

    Server:    $IP
    Port:      5432
    Database:  recipes
    User:      recipebox
    Password:  $RW_PW

Tick "Copy my recipes to it" and click Switch to This Database.
Then copy the web/recipes folder into your web server's site folder (see web/README.md).
(This password is shown only now. If you lose it, just run this script again.)
DONE
