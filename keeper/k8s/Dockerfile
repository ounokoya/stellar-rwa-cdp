# Keeper image: the Stellar CLI, jq and the keeper script. Built by deploy.sh (the CLI binary is copied in).
FROM ubuntu:24.04
RUN apt-get update && apt-get install -y --no-install-recommends jq ca-certificates libdbus-1-3 libudev1 \
 && rm -rf /var/lib/apt/lists/*
COPY stellar /usr/local/bin/stellar
WORKDIR /app
COPY common.sh scripts/common.sh
COPY keeper.sh keeper/keeper.sh
COPY testnet.env deployments/testnet.env
ENTRYPOINT ["/app/keeper/keeper.sh"]
CMD ["--price"]
