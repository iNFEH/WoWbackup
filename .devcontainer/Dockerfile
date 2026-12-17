FROM archlinux:base-devel

# package installs.
RUN pacman -Syu --noconfirm \
    bash \
    git \
    openssh \
    ca-certificates \
    curl \
    wget \
    which \
    procps-ng \
    less \
    man-db \
    man-pages \
    nano \
    ripgrep \
    fd \
    jq \
    unzip \
    tar \
    gzip \
    rustup \
    fontconfig \
    freetype2 \
    libxkbcommon \
    libxkbcommon-x11 \
    libx11 \
    libxcb \
    wayland \
    vulkan-icd-loader \
  && pacman -Scc --noconfirm

RUN useradd -m -s /bin/bash dev \
 && install -d -o dev -g dev -m 0755 /home/dev/code

ENV HOME=/home/dev
ENV SHELL=/bin/bash
ENV PATH=/home/dev/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin

USER dev
WORKDIR /home/dev/code

RUN rustup default stable \
 && rustup component add rustfmt clippy rust-analyzer
