//! The handshake transcript of protocol version 3. [NFR-SEC-1] [AMN-CRY-008]
//!
//! The transcript is the byte string
//!
//! ```text
//! T = item("midgard-pqmtls-transcript-v3", "") ‖ item(label₁, body₁) ‖ item(label₂, body₂) ‖ …
//! item(label, body) = u32le(|label|) ‖ label ‖ u32le(|body|) ‖ body
//! ```
//!
//! and a transcript hash is SHA-256 over the items absorbed so far. Each body is the
//! exact wire encoding of a message or of its signed prefix ([`crate::wire`]), every
//! list in which is preceded by its count and every variable field by its length,
//! and whose decoder is strict (no trailing bytes, canonical set order). So the map
//! from the handshake's values to `T` is injective: the framing is a prefix code, and
//! each body has the decoder as a left inverse. `docs/security/PQ_MTLS_SPEC.md` states
//! the argument; the tests below check it on generated and exhaustively enumerated
//! messages.
//!
//! Version 2 folded fields with `0xff` terminators and unframed key and ciphertext
//! bytes, and left the signatures and their algorithms out of the transcript the key
//! confirmation covered; version 3 replaces that fold.

use pqc_agility::hash::sha256;

/// Domain-separation label of the version 3 transcript, absorbed first.
pub(crate) const TRANSCRIPT_DOMAIN: &[u8] = b"midgard-pqmtls-transcript-v3";

/// Item labels, in the order the handshake absorbs them.
pub(crate) const L_CLIENT_HELLO: &[u8] = b"client-hello";
pub(crate) const L_SERVER_HELLO: &[u8] = b"server-hello";
pub(crate) const L_SERVER_SIGNATURE: &[u8] = b"server-signature";
pub(crate) const L_CLIENT_KEY_EXCHANGE: &[u8] = b"client-key-exchange";
pub(crate) const L_CLIENT_SIGNATURE: &[u8] = b"client-signature";
pub(crate) const L_CLIENT_FINISHED: &[u8] = b"client-finished";

/// A running transcript. It keeps the bytes (a handshake's are tens of kilobytes) so
/// a hash can be taken at any point and the tests can inspect exactly what was bound.
#[derive(Clone)]
pub(crate) struct Transcript {
    bytes: Vec<u8>,
}

impl Transcript {
    /// A transcript holding only the version 3 domain item.
    pub(crate) fn new() -> Self {
        let mut t = Self { bytes: Vec::new() };
        t.absorb(TRANSCRIPT_DOMAIN, b"");
        t
    }

    /// Append one framed item.
    pub(crate) fn absorb(&mut self, label: &[u8], body: &[u8]) {
        frame_item(&mut self.bytes, label, body);
    }

    /// SHA-256 of everything absorbed so far.
    pub(crate) fn hash(&self) -> [u8; 32] {
        sha256(&self.bytes)
    }

    /// The transcript bytes (for tests).
    #[cfg(test)]
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

fn frame_item(o: &mut Vec<u8>, label: &[u8], body: &[u8]) {
    o.extend_from_slice(&(label.len() as u32).to_le_bytes());
    o.extend_from_slice(label);
    o.extend_from_slice(&(body.len() as u32).to_le_bytes());
    o.extend_from_slice(body);
}

#[cfg(test)]
mod tests {
    //! Injectivity of the transcript encoding over the wire types, shown three ways:
    //! (1) the decoder is a left inverse of the encoder on generated messages, so two
    //! messages with one encoding are the same message; (2) the item framing parses
    //! back into exactly the items absorbed; (3) no two distinct handshakes, generated
    //! from deliberately tiny alphabets (so near-collisions are likely) or enumerated
    //! exhaustively over small domains, produce the same transcript bytes. The
    //! generator is a fixed-seed SplitMix64, so every run checks the same cases.
    //! [AMN-CRY-008] [NFR-SEC-1]
    use std::collections::{BTreeSet, HashMap};

    use policy::{ClassificationLevel, Compartment, Purpose, Role};
    use pqc_agility::{
        Capabilities, Ciphertext, KemPublicKey, KemSuiteId, SigId, Signature, VerifyingKey,
    };

    use super::*;
    use crate::handshake::{
        ClientHello, ClientKeyExchange, Finished, HandshakeMessage, ServerHello,
    };
    use crate::identity::{CertTerms, IdentityCert, ServiceId, WorkloadIdentity};
    use crate::posture::Posture;
    use crate::wire::{
        decode_message, encode_cke_signed, encode_client_hello, encode_message,
        encode_server_hello_signed, encode_signature,
    };

    /// SplitMix64 with a fixed seed: deterministic, dependency-free.
    struct Prng(u64);
    impl Prng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }
        fn pick<T: Clone>(&mut self, xs: &[T]) -> T {
            xs[self.below(xs.len())].clone()
        }
        /// Short strings over an alphabet that includes the bytes a lax framing would
        /// confuse with lengths, terminators and separators.
        fn string(&mut self) -> String {
            const ATOMS: &[&str] = &["", "a", "b", "\u{ff}", "\0", "ab", "\u{1}\0\0\0"];
            (0..self.below(3)).map(|_| self.pick(ATOMS)).collect()
        }
        fn bytes(&mut self) -> Vec<u8> {
            (0..self.below(5))
                .map(|_| self.pick(&[0u8, 1, 0xff]))
                .collect()
        }
        fn set<T: Ord>(&mut self, f: impl Fn(String) -> T) -> BTreeSet<T> {
            (0..self.below(4)).map(|_| f(self.string())).collect()
        }
        fn arr32(&mut self) -> [u8; 32] {
            let mut a = [0u8; 32];
            a[self.below(32)] = self.pick(&[1u8, 0xff]);
            a
        }
        fn suite(&mut self) -> KemSuiteId {
            self.pick(&[
                KemSuiteId::MlKem768,
                KemSuiteId::MlKem1024,
                KemSuiteId::HybridX25519MlKem768,
                KemSuiteId::HybridX25519MlKem1024,
            ])
        }
        fn sig_id(&mut self) -> SigId {
            self.pick(&[
                SigId::MlDsa44,
                SigId::MlDsa65,
                SigId::MlDsa87,
                SigId::SlhDsaSha2_128s,
            ])
        }
        fn posture(&mut self) -> Posture {
            Posture {
                level: ClassificationLevel(self.pick(&[0u8, 1, 0xff])),
                compartments: self.set(Compartment),
            }
        }
        fn signature(&mut self) -> Signature {
            let alg = self.sig_id();
            Signature::new(alg, self.bytes())
        }
        fn cert(&mut self) -> IdentityCert {
            let alg = self.sig_id();
            let mut terms = CertTerms::new(
                self.next() % 3,
                self.next() % 3,
                self.next() % 3,
                self.posture(),
            );
            if self.below(2) == 1 {
                terms = terms.with_purposes(self.set(Purpose));
            }
            IdentityCert {
                identity: WorkloadIdentity {
                    id: ServiceId(self.string()),
                    roles: self.set(Role),
                    sig_alg: alg,
                    verifying_key: VerifyingKey::new(alg, self.bytes()),
                },
                terms,
                ca_sig_alg: self.sig_id(),
                ca_signature: self.signature(),
            }
        }
        fn client_hello(&mut self) -> ClientHello {
            ClientHello {
                version: self.pick(&[2u8, 3, 0xff]),
                nonce_c: self.arr32(),
                capabilities: Capabilities {
                    kem_suites: (0..self.below(3)).map(|_| self.suite()).collect(),
                    sig_algs: (0..self.below(3)).map(|_| self.sig_id()).collect(),
                },
                purpose: Purpose(self.string()),
                posture: self.posture(),
            }
        }
        fn server_hello(&mut self) -> ServerHello {
            let suite = self.suite();
            ServerHello {
                nonce_s: self.arr32(),
                suite,
                kem_pk: KemPublicKey::new(self.suite(), self.bytes()),
                cert: self.cert(),
                sig_alg: self.sig_id(),
                sig_r: self.signature(),
            }
        }
        fn cke(&mut self) -> ClientKeyExchange {
            ClientKeyExchange {
                ct: Ciphertext::new(self.suite(), self.bytes()),
                cert: if self.below(3) == 0 {
                    None
                } else {
                    Some(self.cert())
                },
                sig_alg: self.sig_id(),
                sig_i: self.signature(),
                finished_i: self.arr32(),
            }
        }
    }

    /// One handshake's values, in absorption order.
    #[derive(Debug, Clone, PartialEq)]
    struct Run {
        ch: ClientHello,
        sh: ServerHello,
        cke: ClientKeyExchange,
    }

    /// The full version 3 transcript of a run, as both ends build it.
    fn transcript_of(r: &Run) -> Transcript {
        let mut t = Transcript::new();
        t.absorb(L_CLIENT_HELLO, &encode_client_hello(&r.ch));
        t.absorb(
            L_SERVER_HELLO,
            &encode_server_hello_signed(
                &r.sh.nonce_s,
                r.sh.suite,
                &r.sh.kem_pk,
                &r.sh.cert,
                r.sh.sig_alg,
            ),
        );
        t.absorb(L_SERVER_SIGNATURE, &encode_signature(&r.sh.sig_r));
        t.absorb(
            L_CLIENT_KEY_EXCHANGE,
            &encode_cke_signed(&r.cke.ct, r.cke.cert.as_ref(), r.cke.sig_alg),
        );
        t.absorb(L_CLIENT_SIGNATURE, &encode_signature(&r.cke.sig_i));
        t.absorb(L_CLIENT_FINISHED, &r.cke.finished_i);
        t
    }

    /// Parse transcript bytes back into `(label, body)` items: the framing's inverse.
    fn parse_items(mut b: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        let field = |b: &mut &[u8]| {
            let n = u32::from_le_bytes(b[..4].try_into().unwrap()) as usize;
            let v = b[4..4 + n].to_vec();
            *b = &b[4 + n..];
            v
        };
        while !b.is_empty() {
            let label = field(&mut b);
            let body = field(&mut b);
            out.push((label, body));
        }
        out
    }

    /// Rebuild a run from its transcript: the signed prefixes plus the signature
    /// items are whole messages again, and the strict decoder reads them.
    fn run_from_transcript(bytes: &[u8]) -> Run {
        let items = parse_items(bytes);
        let labels: Vec<&[u8]> = items.iter().map(|(l, _)| l.as_slice()).collect();
        assert_eq!(
            labels,
            [
                TRANSCRIPT_DOMAIN,
                L_CLIENT_HELLO,
                L_SERVER_HELLO,
                L_SERVER_SIGNATURE,
                L_CLIENT_KEY_EXCHANGE,
                L_CLIENT_SIGNATURE,
                L_CLIENT_FINISHED
            ]
        );
        let ch = match decode_message(&items[1].1).unwrap() {
            HandshakeMessage::ClientHello(m) => m,
            m => panic!("not a ClientHello: {m:?}"),
        };
        let sh = match decode_message(&[items[2].1.clone(), items[3].1.clone()].concat()).unwrap() {
            HandshakeMessage::ServerHello(m) => m,
            m => panic!("not a ServerHello: {m:?}"),
        };
        let cke = match decode_message(
            &[items[4].1.clone(), items[5].1.clone(), items[6].1.clone()].concat(),
        )
        .unwrap()
        {
            HandshakeMessage::ClientKeyExchange(m) => m,
            m => panic!("not a ClientKeyExchange: {m:?}"),
        };
        Run { ch, sh, cke }
    }

    /// (1) + (2): on generated runs, the transcript parses back into the run, so the
    /// map from runs to transcripts has a left inverse and is injective. Each wire
    /// message round-trips through the strict decoder too.
    #[test]
    fn the_transcript_determines_the_handshake() {
        let mut g = Prng(0x6d69_6467_6172_6433);
        for _ in 0..5_000 {
            let run = Run {
                ch: g.client_hello(),
                sh: g.server_hello(),
                cke: g.cke(),
            };
            assert_eq!(run_from_transcript(transcript_of(&run).bytes()), run);
            for m in [
                HandshakeMessage::ClientHello(run.ch.clone()),
                HandshakeMessage::ServerHello(run.sh.clone()),
                HandshakeMessage::ClientKeyExchange(run.cke.clone()),
                HandshakeMessage::Finished(Finished {
                    finished_r: run.cke.finished_i,
                }),
            ] {
                assert_eq!(decode_message(&encode_message(&m)).unwrap(), m);
            }
        }
    }

    /// (3) A collision search over runs drawn from tiny alphabets: distinct runs never
    /// share transcript bytes.
    #[test]
    fn no_two_generated_handshakes_share_a_transcript() {
        let mut g = Prng(42);
        let mut seen: HashMap<Vec<u8>, Run> = HashMap::new();
        for _ in 0..20_000 {
            let run = Run {
                ch: g.client_hello(),
                sh: g.server_hello(),
                cke: g.cke(),
            };
            let bytes = transcript_of(&run).bytes().to_vec();
            if let Some(prev) = seen.insert(bytes, run.clone()) {
                assert_eq!(prev, run, "two handshakes, one transcript");
            }
        }
    }

    /// (3) Exhaustive small cases: every ClientHello over a small domain (each
    /// capability list up to two entries, three purposes, two levels, every subset of
    /// three compartments) has its own transcript; and so does every certificate
    /// variation that moves bytes between adjacent fields.
    #[test]
    fn small_domains_are_enumerated_without_a_collision() {
        let suites = [KemSuiteId::MlKem768, KemSuiteId::HybridX25519MlKem768];
        let sigs = [SigId::MlDsa65, SigId::MlDsa87];
        let lists = |n: usize| -> Vec<Vec<usize>> {
            let mut out = vec![vec![]];
            for a in 0..n {
                out.push(vec![a]);
                for b in 0..n {
                    out.push(vec![a, b]);
                }
            }
            out
        };
        let strings = ["", "\u{ff}", "\u{1}\0\0\0"];
        let subsets = |xs: &[&str]| -> Vec<BTreeSet<String>> {
            (0..1u32 << xs.len())
                .map(|m| {
                    xs.iter()
                        .enumerate()
                        .filter(|(i, _)| m & (1 << i) != 0)
                        .map(|(_, s)| s.to_string())
                        .collect()
                })
                .collect()
        };
        let mut seen = HashMap::new();
        let mut count = 0;
        for version in [2u8, 3] {
            for ks in lists(suites.len()) {
                for ss in lists(sigs.len()) {
                    for purpose in strings {
                        for level in [0u8, 0xff] {
                            for comps in subsets(&strings) {
                                let ch = ClientHello {
                                    version,
                                    nonce_c: [0; 32],
                                    capabilities: Capabilities {
                                        kem_suites: ks.iter().map(|&i| suites[i]).collect(),
                                        sig_algs: ss.iter().map(|&i| sigs[i]).collect(),
                                    },
                                    purpose: Purpose(purpose.into()),
                                    posture: Posture {
                                        level: ClassificationLevel(level),
                                        compartments: comps.into_iter().map(Compartment).collect(),
                                    },
                                };
                                let mut t = Transcript::new();
                                t.absorb(L_CLIENT_HELLO, &encode_client_hello(&ch));
                                count += 1;
                                if let Some(prev) = seen.insert(t.bytes().to_vec(), ch.clone()) {
                                    assert_eq!(prev, ch, "two ClientHellos, one transcript");
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(seen.len(), count);
        assert_eq!(count, 2 * 7 * 7 * 3 * 2 * 8);

        // Certificates: move bytes between the service id, a role, a compartment, a
        // purpose and the key, with and without purposes bound.
        let mut certs = HashMap::new();
        let mut n = 0;
        for id in strings {
            for role in subsets(&strings[1..]) {
                for comp in subsets(&strings[1..]) {
                    for purposes in [
                        None,
                        Some(BTreeSet::new()),
                        Some(subsets(&strings[..2])[3].clone()),
                    ] {
                        for key in [vec![], vec![0xff], vec![1, 0, 0, 0]] {
                            let mut terms = CertTerms::new(
                                0,
                                0,
                                1,
                                Posture {
                                    level: ClassificationLevel(0),
                                    compartments: comp.iter().cloned().map(Compartment).collect(),
                                },
                            );
                            if let Some(p) = &purposes {
                                terms = terms.with_purposes(p.iter().cloned().map(Purpose));
                            }
                            let cert = IdentityCert {
                                identity: WorkloadIdentity {
                                    id: ServiceId(id.into()),
                                    roles: role.iter().cloned().map(Role).collect(),
                                    sig_alg: SigId::MlDsa65,
                                    verifying_key: VerifyingKey::new(SigId::MlDsa65, key),
                                },
                                terms,
                                ca_sig_alg: SigId::MlDsa65,
                                ca_signature: Signature::new(SigId::MlDsa65, vec![]),
                            };
                            let body = encode_server_hello_signed(
                                &[0; 32],
                                KemSuiteId::MlKem768,
                                &KemPublicKey::new(KemSuiteId::MlKem768, vec![]),
                                &cert,
                                SigId::MlDsa65,
                            );
                            n += 1;
                            if let Some(prev) = certs.insert(body, cert.clone()) {
                                assert_eq!(prev, cert, "two certificates, one encoding");
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(certs.len(), n);
    }

    /// The framing alone: moving a byte from one item's body to the next item's label
    /// or body changes the transcript.
    #[test]
    fn item_framing_is_a_prefix_code() {
        let mut a = Transcript::new();
        a.absorb(b"x", b"ab");
        a.absorb(b"y", b"");
        let mut b = Transcript::new();
        b.absorb(b"x", b"a");
        b.absorb(b"y", b"b");
        let mut c = Transcript::new();
        c.absorb(b"x", b"a");
        c.absorb(b"by", b"");
        assert_ne!(a.bytes(), b.bytes());
        assert_ne!(a.bytes(), c.bytes());
        assert_ne!(b.bytes(), c.bytes());
        assert_eq!(parse_items(a.bytes()).len(), 3);
    }
}
