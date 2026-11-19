#!/bin/sh
# One-off: rename the Railway update server from Midad to Rahl.
# Project midad -> rahl, service midad-ota -> rahl-ota, volume -> rahl-ota-volume,
# domain midad-ota-production.up.railway.app -> rahl-ota-production.up.railway.app.
# A service has one Railway domain, so the old one stops answering.
# Uses the Railway CLI's login (~/.railway/config.json).
set -eu
PROJECT=11c38fab-4a4f-4c93-9b0a-b1fc94729d8e
ENV=7481b053-cda3-4e2c-8aff-458fcf65751e
SERVICE=ed3901c3-8194-4dbe-b81c-ef12cebfb36b
VOLUME=60ac3189-6f79-4e44-a756-d80138e33b76
DOMAIN_ID=356d2951-af08-46e1-9c7d-865ec5626b84
NEW_DOMAIN=rahl-ota-production.up.railway.app

TOKEN=$(python3 -c "import json,os;u=json.load(open(os.path.expanduser('~/.railway/config.json')))['user'];print(u.get('token') or u['accessToken'])")
gql() {
	printf '%s\n' "$1"
	curl -s https://backboard.railway.com/graphql/v2 -H "Authorization: Bearer $TOKEN" \
		-H 'Content-Type: application/json' -d "{\"query\":\"$1\"}"
	echo
}
gql "mutation { projectUpdate(id: \\\"$PROJECT\\\", input: {name: \\\"rahl\\\"}) { name } }"
gql "mutation { serviceUpdate(id: \\\"$SERVICE\\\", input: {name: \\\"rahl-ota\\\"}) { name } }"
gql "mutation { volumeUpdate(volumeId: \\\"$VOLUME\\\", input: {name: \\\"rahl-ota-volume\\\"}) { name } }"
gql "mutation { serviceDomainUpdate(input: {serviceDomainId: \\\"$DOMAIN_ID\\\", serviceId: \\\"$SERVICE\\\", environmentId: \\\"$ENV\\\", domain: \\\"$NEW_DOMAIN\\\"}) }"
echo "check: curl -s https://$NEW_DOMAIN/ | head"
