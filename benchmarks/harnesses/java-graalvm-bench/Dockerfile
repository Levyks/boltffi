# Toolchain for running run-bench.sh on Linux; the sources are copied in separately.
FROM rust:latest AS rust

FROM container-registry.oracle.com/graalvm/native-image:25-ol10
# boltffi links the JNI library with clang.
RUN (command -v microdnf >/dev/null && microdnf install -y clang || dnf install -y clang) && clang --version
ENV RUSTUP_HOME=/opt/rustup CARGO_HOME=/opt/cargo
ENV PATH=/opt/cargo/bin:$PATH
COPY --from=rust /usr/local/cargo/bin /opt/cargo/bin
COPY rust-toolchain.toml /tmp/toolchain/
RUN cd /tmp/toolchain && rustup toolchain install --profile minimal
WORKDIR /work
ENTRYPOINT []
CMD ["sleep", "infinity"]
