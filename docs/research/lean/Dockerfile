FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive
RUN apt-get update && apt-get install -y --no-install-recommends curl git ca-certificates xz-utils python3 && rm -rf /var/lib/apt/lists/*
ENV ELAN_HOME=/opt/elan PATH=/opt/elan/bin:$PATH
RUN curl -sSfL https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh | sh -s -- -y --default-toolchain none
RUN git clone --depth 1 https://github.com/leanprover-community/mathlib4 /mathlib4
WORKDIR /mathlib4
RUN lake exe cache get && lake build Mathlib
WORKDIR /workspace
