# Runtime-only installation verification. CI builds the test binary once in the
# normal project image and mounts it read-only into each distribution.
ARG BASE_IMAGE=ubuntu:22.04
FROM ${BASE_IMAGE}
# MIME detection is a PackageKit InstallFiles input, independent of ELF deps.
# dpkg-deb/dpkg-query are already part of the base distribution's dpkg package.
# Use the Azure Ubuntu archive for this test matrix because the default archive
# hosts time out. Keep all original pockets and APT's Ubuntu archive trust anchors.
RUN set -e; \
    . /etc/os-release; \
    if [ "$ID" = ubuntu ]; then \
        for sources in /etc/apt/sources.list /etc/apt/sources.list.d/ubuntu.sources; do \
            if [ -f "$sources" ]; then \
                sed -i -e 's|://archive.ubuntu.com/ubuntu|://azure.archive.ubuntu.com/ubuntu|g' \
                    -e 's|://security.ubuntu.com/ubuntu|://azure.archive.ubuntu.com/ubuntu|g' "$sources"; \
            fi; \
        done; \
    fi; \
    apt-get update -o APT::Update::Error-Mode=any \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        packagekit pkexec dbus ca-certificates shared-mime-info \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /run/dbus /run/anywork-updater-test
CMD ["/bin/bash"]
